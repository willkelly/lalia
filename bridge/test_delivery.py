"""Synthetic only. Set LALIA_PEER and LALIA_DISCORD to exercise real drivers."""

import asyncio
import configparser
from functools import partial
import json
import os
from pathlib import Path
import shlex
import signal
import socket
import subprocess
import sys
import tempfile
import unittest

if __package__:
    from . import collector, delivery, writer
    from .spool import Spool
    from .test_spool import message
else:
    import collector
    import delivery
    import writer
    from spool import Spool
    from test_spool import message


PEER = os.environ.get("LALIA_PEER")
SIGNER = os.environ.get("LALIA_DISCORD")


class DeliveryTest(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.db = Spool(self.root / "one", "1")
        self.addCleanup(self.db.close)

    def test_credentials_are_separate_and_bounded(self):
        config = {"genesis": "01" * 32, "guild": "1", "baselines": {"2": "8"}}
        (self.root / "config").write_text(json.dumps(config))
        (self.root / "token").write_text("fixture\n")
        self.assertEqual(collector.configuration(self.root), (config, "fixture"))
        (self.root / "token").write_text("a" * 4097)
        with self.assertRaises(ValueError):
            collector.configuration(self.root)

    def test_only_one_writer_can_own_the_socket_directory(self):
        directory = self.root / "sockets"
        with writer.exclusive(directory):
            with self.assertRaisesRegex(delivery.DeliveryError, "already running"):
                with writer.exclusive(directory):
                    self.fail("second writer replaced the active sockets")
        with writer.exclusive(directory):
            self.assertTrue(directory.is_dir())

    def test_pull_requires_a_dedicated_outbox_identity(self):
        identity = self.root / "identity"
        identity.touch(mode=0o600)
        host = "lalia-outbox@collector.invalid"
        with self.assertRaises(FileNotFoundError):
            writer.ssh_command("a", host, identity)
        (self.root / "a.known_hosts").touch(mode=0o600)
        command = writer.ssh_command("a", host, identity)
        self.assertEqual(command[-3:], ["-i", identity, host])
        for label, destination in [("../b", host), ("a", "admin@collector.invalid"),
                                   ("a", host + " extra")]:
            with self.assertRaises(delivery.DeliveryError):
                writer.ssh_command(label, destination, identity)
        identity.chmod(0o644)
        with self.assertRaises(delivery.DeliveryError):
            writer.ssh_command("a", host, identity)

    def test_user_service_passes_the_matching_identity_to_each_pull(self):
        units = Path(__file__).resolve().parents[1] / "deploy/discord/home"
        unit = (units / "lalia-discord-pull@.service").read_text()
        line, = [s.removeprefix("ExecStart=") for s in unit.splitlines() if s.startswith("ExecStart=")]
        for name in ("a", "b"):
            host = f"collector-{name}.invalid"
            identity = self.root / f".config/lalia/discord-writer/{name}.key"
            identity.parent.mkdir(parents=True, exist_ok=True)
            identity.touch(mode=0o600)
            hosts = identity.with_name(name + ".known_hosts")
            hosts.touch(mode=0o600)
            argv = [s.replace("%h", str(self.root)).replace("%i", name)
                    .replace("${COLLECTOR_HOST}", host) for s in shlex.split(line)]
            start = argv.index(str(self.root / ".local/share/lalia/discord-writer/writer.py"))
            run, (path, command) = writer.launch(argv[start + 1:], self.root)
            self.assertIs(run, writer.pull)
            self.assertEqual(path, self.root / "lalia-discord" / name)
            self.assertEqual(command[-3:], ["-i", identity, "lalia-outbox@" + host])
            # Ask OpenSSH to parse the actual settings without making a connection.
            options = subprocess.check_output([command[0], "-G", *command[1:]], text=True).splitlines()
            self.assertIn(f"userknownhostsfile {hosts}", options)
            self.assertIn("globalknownhostsfile none", options)
            self.assertIn("updatehostkeys false", options)

    @unittest.skipUnless(PEER, "set LALIA_PEER")
    async def test_service_ready_means_both_sockets_can_serve_a_live_profile(self):
        units = Path(__file__).resolve().parents[1] / "deploy/discord/home"
        service = configparser.ConfigParser(interpolation=None)
        service.read(units / "lalia-discord-writer.service")
        self.assertEqual(service["Service"]["Type"], "notify")
        profile = self.root / "profile"

        def cli(*args, data=b""):
            return subprocess.check_output([PEER, profile, "network", *args], input=data)

        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as reserve:
            reserve.bind(("127.0.0.1", 0))
            cli("create", f"127.0.0.1:{reserve.getsockname()[1]}", data=cli("recovery-code"))
        cli("set-connection", json.loads(cli("connection"))["revision"], "direct")
        config = self.root / "writer.json"
        config.touch(mode=0o600)
        config.write_text(json.dumps({"peer": PEER, "profile": str(profile),
                                      "authorizations": {"a": "00", "b": "11"}}))
        with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as notice:
            notify = str(self.root / "notify")
            notice.bind(notify)
            notice.setblocking(False)
            child = await asyncio.create_subprocess_exec(
                sys.executable, "-E", "-s", "-B", writer.__file__, "serve", config,
                env=dict(os.environ, NOTIFY_SOCKET=notify, XDG_RUNTIME_DIR=str(self.root)))
            exited = asyncio.create_task(child.wait())
            ready = asyncio.create_task(asyncio.get_running_loop().sock_recv(notice, 64))
            try:
                await asyncio.wait((exited, ready), return_when=asyncio.FIRST_COMPLETED)
                self.assertFalse(exited.done(), "writer exited before listening")
                self.assertEqual(ready.result(), b"READY=1\nSTATUS=Listening for Discord pages.")
                for name in ("a", "b"):
                    _, sink = await asyncio.open_unix_connection(self.root / "lalia-discord" / name)
                    sink.close()
                    await sink.wait_closed()
            finally:
                ready.cancel()
                if child.returncode is None:
                    child.send_signal(signal.SIGINT)
                self.assertEqual(await exited, 0)
        self.assertTrue(json.loads(cli("devices"))["local"])

    async def test_pull_forwards_one_exact_page_and_receipt_and_detects_eof(self):
        path = self.root / "socket"
        page = b"ab" * 65537
        result = self.root / "receipt"
        # Exercise both pipes with a page larger than a stream read.
        command = [sys.executable, "-I", "-B", "-c", """
import pathlib, sys
print("ab" * 65537, flush=True)
pathlib.Path(sys.argv[1]).write_bytes(sys.stdin.buffer.readline())
""", result]

        async def receive(reader, sink):
            try:
                data = await reader.readline()
                sink.write(delivery.receipt(data[:-1], b"stored"))
                await sink.drain()
                await reader.read()
            finally:
                sink.close()

        async with await asyncio.start_unix_server(receive, path, limit=delivery.MAX_HEX):
            with self.assertRaisesRegex(delivery.DeliveryError, "closed"):
                await writer.pull(path, command)
        self.assertEqual(result.read_bytes(), delivery.receipt(page, b"stored"))

    async def test_split_lost_receipt_and_stale_ack(self):
        self.db.catch_up("2", [message("9"), message("10")])

        async def sign(rows):
            return None if len(rows) > 1 else rows[0]["message_id"].encode().hex().encode()

        async def exchange(page):
            if page == b"39":
                self.db.delete("2", ["9"])
                return delivery.receipt(page, b"stored")
            return delivery.receipt(b"39", b"stored")

        with self.assertRaises(delivery.DeliveryError):
            await delivery.deliver(self.db, self.db.pending(), sign, exchange)
        self.assertEqual([(r["message_id"], r["deleted"]) for r in self.db.pending()],
                         [("9", True), ("10", False)])

    async def test_future_title_refusal_keeps_the_connection_delivering_messages(self):
        class Local(writer.Writer):
            async def append(self, scope, page):
                return self.view

        local = Local(None)
        db = Spool(self.root / "titles", "1", title_channels=("2",))
        self.addCleanup(db.close)
        db.observe_title("2", "private-title", 2**60, fresh=True)

        async def sign(rows):
            return json.dumps(rows).encode().hex().encode()

        title = await sign(db.pending())
        # Neither human-readable text nor a contradictory success is a refusal.
        for view in ({"error": "Discord channel observation is too far in the future."},
                     {"error": None, "error_kind": "discord_future_title", "discord_pending": False}):
            local.view = view
            with self.assertRaises(delivery.DeliveryError):
                await local.submit("scope", title)

        outbox = delivery.Outbox(db, sign)
        a, b = socket.socketpair()
        incoming, outgoing = await asyncio.open_connection(sock=a)
        reader, connection = await asyncio.open_connection(sock=b)
        self.addCleanup(outgoing.close)
        self.addCleanup(connection.close)
        with self.assertLogs(Spool.__module__, level="WARNING") as log:
            async with asyncio.TaskGroup() as tasks:
                tasks.create_task(outbox.send(incoming, outgoing))
                self.assertEqual(await reader.readline(), title + b"\n")
                db.catch_up("2", [message(), message("10")])
                outbox.changed.set()
                local.view = {"error": "private-reason", "error_kind": "discord_future_title"}
                refusal = await local.submit("scope", title)
                self.assertEqual(refusal, delivery.receipt(title, b"future_title"))
                connection.write(refusal)

                page = (await reader.readline()).removesuffix(b"\n")
                rows = json.loads(bytes.fromhex(page.decode()))
                self.assertEqual([row["message_id"] for row in rows], ["9", "10"])
                self.assertTrue(db.observe_title("2", "renamed", 40, fresh=True))
                outbox.changed.set()
                local.view = {"error": None, "discord_pending": False}
                connection.write(await local.submit("scope", page))

                corrected = (await reader.readline()).removesuffix(b"\n")
                row, = json.loads(bytes.fromhex(corrected.decode()))
                self.assertEqual((row["channel_name"], row["observed_ms"]), ("renamed", 40))
                connection.write(await local.submit("scope", corrected))
                await connection.drain()
                connection.write_eof()
        self.assertEqual([r.getMessage() for r in log.records], [
            "Quarantined a future Discord channel title; check collector and writer clocks. "
            "Message sync continues."])
        self.assertFalse(db.pending())
        self.assertEqual(db.cursor("2"), "10")

    async def test_future_title_reply_requires_matching_digest_and_standalone_title(self):
        async def sign(rows):
            return b"12"

        async def refuse(page):
            return delivery.receipt(page, b"future_title")

        async def mismatch(page):
            return await refuse(b"34")

        db = Spool(self.root / "titles", "1", title_channels=("2",))
        self.addCleanup(db.close)
        db.observe_title("2", "private-title", 2**60)
        title = db.pending()
        with self.assertRaises(delivery.DeliveryError):
            await delivery.deliver(db, title, sign, mismatch)
        self.assertEqual(db.pending(), title)
        for mid in ("9", "10"):
            db.ingest("2", message(mid))
            rows = db.pending()
            with self.assertRaises(delivery.DeliveryError):
                await delivery.deliver(db, rows, sign, refuse)
            self.assertEqual(db.pending(), rows)
        db.ack(rows)
        self.assertEqual(db.pending(), title)

    async def test_socket_wakes_on_commit_and_exits_on_eof(self):
        async def sign(rows):
            return b"12"

        outbox = delivery.Outbox(self.db, sign)
        a, b = socket.socketpair()
        incoming, outgoing = await asyncio.open_connection(sock=a)
        reader, connection = await asyncio.open_connection(sock=b)
        try:
            async with asyncio.TaskGroup() as tasks:
                tasks.create_task(outbox.send(incoming, outgoing))
                self.db.ingest("2", message())
                outbox.changed.set()
                self.assertEqual(await reader.readline(), b"12\n")
                connection.write(delivery.receipt(b"12", b"stored"))
                await connection.drain()
                connection.write_eof()
            self.assertFalse(self.db.pending())
        finally:
            outgoing.close()
            connection.close()

    @unittest.skipUnless(PEER and SIGNER, "set LALIA_PEER and LALIA_DISCORD")
    async def test_two_real_signers_one_encrypted_writer_and_restart(self):
        profile = self.root / "network"

        def cli(*args, data=b""):
            return subprocess.check_output([PEER, profile, "network", *args], input=data)

        reader = self.root / "reader"
        exchange_file = self.root / "exchange"

        def guest(*args, data=b""):
            return subprocess.check_output([PEER, reader, "network", *args], input=data)

        with (socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as a,
              socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as b):
            for sock in (a, b):
                sock.bind(("127.0.0.1", 0))
            exchange_file.write_bytes(cli("create", f"127.0.0.1:{a.getsockname()[1]}",
                                          data=cli("recovery-code")))
            exchange_file.write_bytes(guest("request", f"127.0.0.1:{b.getsockname()[1]}",
                                            exchange_file, data=guest("recovery-code")))
            exchange_file.write_bytes(cli("invite", exchange_file))
            guest("join", exchange_file)
        for run in (cli, guest):
            run("set-connection", json.loads(run("connection"))["revision"], "direct")
        tip = json.loads(cli("devices"))["tip"]

        def issue(name):
            key = self.root / name
            public = subprocess.check_output([SIGNER, key, "init"], text=True).strip()
            request = {"guild": "1", "channels": ["2"], "bridge": public}
            grant = json.loads(cli("authorize-discord", tip, data=json.dumps(request).encode()))
            return grant["authorization"], partial(delivery.sign, SIGNER, key, grant["genesis"])

        first, sign1 = issue("key1")
        second, sign2 = issue("key2")
        other = Spool(self.root / "two", "1", title_channels=("2",))
        self.addCleanup(other.close)
        channel = "#discord-1-2"
        subscribe = {"op": "snapshot", "discord_channels": [channel]}

        def check_title(view, name, count):
            self.assertEqual([c["name"] for c in view["chats"] if c["id"] == channel], [name])
            self.assertEqual(view["discord_channels"][channel]["count"], count)

        # With no messages at all, the title itself must await remote storage.
        self.assertTrue(other.observe_title("2", "fast clock", 2**60))
        async with writer.driver(PEER, profile) as local:
            with self.assertLogs(Spool.__module__, level="WARNING"):
                await delivery.deliver(other, other.pending(), sign2, partial(local.submit, second))
            self.assertFalse(other.pending())
            self.assertNotIn(channel, (await local.request(subscribe))["discord_channels"])
        self.assertTrue(other.observe_title("2", "café", 100))
        title = await sign2(other.pending())
        async with writer.driver(PEER, profile) as local:
            view = await local.append(second, title)
            self.assertTrue(view["discord_pending"])
            self.assertEqual(view["rows"], [])
        async with writer.driver(PEER, reader) as remote, writer.driver(PEER, profile) as local:
            await delivery.deliver(other, other.pending(), sign2, partial(local.submit, second))
            self.assertFalse(other.pending())
            view = await remote.request(subscribe)
            check_title(view, "#café", 0)
            self.assertEqual(view["rows"], [])

        self.db.catch_up("2", [message()])
        other.catch_up("2", [message(), message("10", content="second item")])
        journal = profile / "network.journal"
        async with writer.driver(PEER, profile) as local:
            page = await sign1(self.db.pending())
            with self.assertRaises(delivery.DeliveryError):
                await local.submit(second, page)
            # A local commit with the reader offline cannot release either outbox.
            self.assertTrue((await local.append(first, page))["discord_pending"])
            self.assertTrue((await local.append(second, await sign2(self.db.pending())))["discord_pending"])
        async with writer.driver(PEER, reader), writer.driver(PEER, profile) as local:
            self.assertEqual(await local.submit(first, page), delivery.receipt(page, b"stored"))
            original = journal.read_bytes()
            # Lose the confirmed receipt; the next submission must be a no-op.
            await delivery.deliver(self.db, self.db.pending(), sign1, partial(local.submit, first))
            self.assertEqual(original, journal.read_bytes())
            replies = []

            async def exchange(page):
                ack = await local.submit(second, page)
                replies.append(ack.split()[0])
                return ack

            await delivery.deliver(other, other.pending(), sign2, exchange)
            self.assertEqual(replies, [b"split", b"stored", b"stored"])
            self.db.delete("2", ["9"])
            await delivery.deliver(self.db, self.db.pending(), sign1, partial(local.submit, first))
            check_title(await local.request(subscribe), "#café", 2)
            self.assertTrue(other.observe_title("2", "reading-room", 200))
            await delivery.deliver(other, other.pending(), sign2, partial(local.submit, second))
            # A delayed retry of the original observation cannot undo the rename.
            self.assertEqual(await local.submit(second, title), delivery.receipt(title, b"stored"))
        self.assertFalse(self.db.pending() or other.pending())
        self.assertNotIn(b"second item", journal.read_bytes())
        self.assertNotIn(b"reading-room", journal.read_bytes())
        for directory in (profile, reader):
            async with writer.driver(PEER, directory) as peer:
                view = await peer.request({"op": "snapshot"})
                texts = ["deleted on Discord", "second item"]
                self.assertEqual([r["text"] for r in view["rows"]], texts)
                view = await peer.request(subscribe)
                check_title(view, "#reading-room", 2)
                self.assertEqual([(r["id"], r["chat"], r["text"]) for r in view["rows"]], [
                    ("discord:1:2:9", channel, texts[0]), ("discord:1:2:10", channel, texts[1]),
                ])
