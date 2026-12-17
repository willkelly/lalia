"""Private collector outbox. Only an exact reply can consume a revision."""

import asyncio
from hashlib import sha256
import json
import re


class DeliveryError(Exception):
    """No upstream exception text, identifiers or record contents."""


MAX_HEX = 2 * 256 * 1024


def receipt(page, result):
    return result + b" " + sha256(page).hexdigest().encode() + b"\n"


def valid(page):
    return 0 < len(page) <= MAX_HEX and not len(page) % 2 and re.fullmatch(b"[0-9a-f]+", page)


async def sign(binary, key, genesis, rows):
    # One bounded request per child. The child never needs the bot token.
    child = await asyncio.create_subprocess_exec(
        binary, key, "sign", stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.DEVNULL, env={})
    try:
        data = json.dumps({"genesis": genesis, "rows": rows}).encode() + b"\n"
        answer, _ = await child.communicate(data)
    finally:
        if child.returncode is None:
            child.kill()
            await child.wait()
    if child.returncode:
        raise DeliveryError("Signer failed")
    response = json.loads(answer)
    if response == {"error": "limit"}:
        return None
    if set(response) != {"signed"} or not valid(response["signed"].encode()):
        raise DeliveryError("Signer rejected a page")
    return response["signed"].encode()


async def deliver(spool, rows, signer, exchange):
    """Split only on size or partial overlap. Commit each accepted half.

    Retain the original revision tokens across both awaits: a newer edit
    arriving during delivery must stay pending, even after a successful ACK.
    """
    page = await signer(rows)
    if page is not None:
        reply = await exchange(page)
        if reply == receipt(page, b"stored"):
            spool.ack(rows)
            return
        if reply == receipt(page, b"future_title") and spool.refuse_future_title(rows):
            return
        if reply != receipt(page, b"split"):
            raise DeliveryError("Missing or incorrect storage receipt")
    mid = len(rows) // 2
    if not mid:
        raise DeliveryError("A single Discord record cannot fit")
    await deliver(spool, rows[:mid], signer, exchange)
    await deliver(spool, rows[mid:], signer, exchange)


class Outbox:
    """One consumer on a private local socket, woken by committed arrivals."""

    def __init__(self, spool, signer):
        self.spool = spool
        self.signer = signer
        self.changed = asyncio.Event()
        self.busy = False

    async def send(self, reader, writer):
        async def exchange(page):
            writer.write(page + b"\n")
            await writer.drain()
            return await reader.readline()

        while True:
            self.changed.clear()
            rows = self.spool.pending()
            if rows:
                await deliver(self.spool, rows, self.signer, exchange)
                continue
            # Release an idle connection on disconnect even if no further
            # messages are collected. A receipt before its page is invalid.
            async with asyncio.TaskGroup() as tasks:
                disconnect = tasks.create_task(reader.read(1))
                wake = tasks.create_task(self.changed.wait())
                done, pending = await asyncio.wait(
                    (disconnect, wake), return_when=asyncio.FIRST_COMPLETED)
                for task in pending:
                    task.cancel()
            if disconnect in done:
                return

    async def serve(self, reader, writer):
        try:
            if self.busy:
                return
            self.busy = True
            try:
                await self.send(reader, writer)
            finally:
                self.busy = False
        except (ConnectionError, BrokenPipeError):
            pass
        except Exception:
            # Diagnostics must not include signer replies or SQLite data.
            print("Delivery interrupted; unacknowledged revisions retained.", flush=True)
        finally:
            writer.close()
