"""Exercise the forced command over private Unix sockets and SSH-like pipes."""

import asyncio
import os
from pathlib import Path
import stat
import sys
import tempfile
import unittest

if __package__:
    from . import collector
else:
    import collector


class OptionsTest(unittest.TestCase):
    def test_history_and_titles_are_independent_explicit_options(self):
        self.assertEqual(collector.options([]), {"channel_titles": False, "full_history": False})
        self.assertEqual(collector.options(["--channel-titles"]),
                         {"channel_titles": True, "full_history": False})
        self.assertEqual(collector.options(["--full-history", "--channel-titles"]),
                         {"channel_titles": True, "full_history": True})
        for args in (["--channel"], ["connect", "--channel-titles"], ["--channel-titles", "1"],
                     ["--full-history", "--full-history"]):
            with self.subTest(args=args), self.assertRaises(ValueError):
                collector.options(args)


class TransportTest(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name) / "outbox.sock"
        self.path.parent.chmod(0o750)

    async def transport(self):
        accepted = asyncio.get_running_loop().create_future()

        def accept(reader, writer):
            accepted.set_result((reader, writer))

        server = await collector.listen(accept, self.path, os.getegid())
        self.addCleanup(server.close)
        child = await asyncio.create_subprocess_exec(
            sys.executable, "-E", "-s", "-B", "-c",
            "import collector, sys; collector.connect(sys.argv[1])", self.path,
            cwd=Path(__file__).parent, env={}, stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE, limit=4096)

        async def finish():
            child.stdin.close()
            if child.returncode is None:
                child.kill()
            await child.wait()

        self.addAsyncCleanup(finish)
        reader, writer = await accepted
        self.addCleanup(writer.close)
        return child, reader, writer

    async def test_group_socket_and_collector_disconnect_with_idle_stdin(self):
        child, _, writer = await self.transport()
        info = self.path.stat()
        self.assertTrue(stat.S_ISSOCK(info.st_mode))
        self.assertEqual(stat.S_IMODE(info.st_mode), 0o660)
        self.assertEqual(info.st_uid, os.geteuid())
        self.assertEqual(info.st_gid, os.getegid())
        self.assertEqual(self.path.parent.stat().st_gid, os.getegid())
        self.assertEqual(stat.S_IMODE(self.path.parent.stat().st_mode), 0o750)
        writer.write(b"12\n")
        writer.close()
        self.assertEqual(await child.stdout.read(), b"12\n")
        self.assertEqual(await child.wait(), 0)

    async def test_receipts_flow_under_output_backpressure_and_half_close(self):
        child, reader, writer = await self.transport()
        page = b"ab" * (256 * 1024) + b"\n"
        writer.write(page)
        first = await child.stdout.readexactly(1)
        # Leave stdout stalled. The other direction must keep flowing.
        receipts = b"stored " + b"01" * 32 + b"\n"
        child.stdin.write(receipts)
        child.stdin.close()
        self.assertEqual(await reader.read(), receipts)
        writer.write(b"cd\n")
        writer.close()
        self.assertEqual(first + await child.stdout.read(), page + b"cd\n")
        self.assertEqual(await child.wait(), 0)

    async def test_refuse_replaceable_or_public_socket_directory(self):
        for mode in (0o770, 0o755):
            self.path.parent.chmod(mode)
            with self.assertRaises(PermissionError):
                await collector.listen(None, self.path, os.getegid())
            self.assertFalse(self.path.exists())
