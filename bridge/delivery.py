"""Private collector outbox. Only an exact reply can consume a revision."""

import asyncio
from hashlib import sha256
import json
import re


class DeliveryError(Exception):
    """No upstream exception text, identifiers or record contents."""


MAX_HEX = 2 * 256 * 1024
MAX_LINE = MAX_HEX + 1024  # JSON framing and up to 64 aligned slots
PREPARE = b"prepare "
CONFIRM = b"confirm "
INTERRUPT = b"interrupt\n"
MAX_REQUEST = MAX_LINE + len(CONFIRM) + 20 + 2  # count, space, newline
RUN = 128


def receipt(page, result):
    return result + b" " + sha256(page).hexdigest().encode() + b"\n"


def valid(page):
    return 0 < len(page) <= MAX_HEX and not len(page) % 2 and re.fullmatch(b"[0-9a-f]+", page)


def encode(batch):
    return json.dumps(batch, separators=(",", ":")).encode()


def decode(page):
    """Require one unambiguous bounded envelope; never forward extra fields."""
    if len(page) > MAX_LINE:
        raise DeliveryError("Oversized page")
    try:
        batch = json.loads(page)
    except (ValueError, RecursionError):
        raise DeliveryError("Malformed page") from None
    if (not isinstance(batch, dict) or set(batch) != {"manifest", "parts"}
            or not isinstance(batch["parts"], list) or not 1 <= len(batch["parts"]) <= 64
            or batch["manifest"] is None or encode(batch) != page):
        raise DeliveryError("Malformed page")
    total = 0
    for item in [batch["manifest"], *batch["parts"]]:
        if item is not None:
            if not isinstance(item, str) or not valid(item.encode()):
                raise DeliveryError("Malformed page")
            total += len(item)
    if total > MAX_HEX:
        raise DeliveryError("Oversized page")
    return batch


async def sign(binary, key, genesis, rows):
    # One bounded request per child. The child never needs the bot token.
    child = await asyncio.create_subprocess_exec(
        binary, key, "sign-detached", stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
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
    if json.loads(answer) == {"error": "limit"}:
        return None
    return decode(answer.removesuffix(b"\n"))


async def stage(spool, rows, signer):
    batch = await signer(rows)
    if batch is None:
        await split(spool, rows, signer)
        return
    if (len(batch["parts"]) != len(rows)
            or any((part is None) != row.get("deleted", False)
                   for row, part in zip(rows, batch["parts"]))):
        raise DeliveryError("Signer returned inconsistent parts")
    spool.stage(rows, **batch)


async def split(spool, rows, signer):
    mid = len(rows) // 2
    if not mid:
        raise DeliveryError("A single Discord record cannot fit")
    await stage(spool, rows[:mid], signer)
    await stage(spool, rows[mid:], signer)


async def deliver(spool, signer, exchange):
    """Prepare a bounded run, then resubmit from disk under the shared cut."""
    claims = spool.claims(RUN)
    for _ in range(RUN - len(claims)):
        rows = spool.pending(unsigned=True)
        if not rows:
            break
        await stage(spool, rows, signer)
    claims = spool.claims(RUN)
    prepared = []
    for claim in claims:
        page = PREPARE + encode(spool.signed(claim, prepare=True))
        reply = await exchange(page)
        if reply == receipt(page, b"prepared"):
            prepared.append(claim)
        elif reply == receipt(page, b"future_title") and spool.is_title(claim):
            spool.finish(claim, b"future_title")
        elif reply == receipt(page, b"split"):
            rows = spool.unstage(claim)
            if rows:
                await split(spool, rows, signer)
        else:
            raise DeliveryError("Missing or incorrect preparation receipt")
    for claim in prepared:
        # A Gateway delete can arrive during any exchange. Never send
        # a cached body or wait for a slot whose tombstone is still queued.
        batch = spool.signed(claim)
        if batch is None:
            continue
        page = encode(batch)
        reply = await exchange(page)
        if reply == receipt(page, b"held"):
            spool.hold(claim)
        elif reply == receipt(page, b"stored"):
            spool.finish(claim, b"stored")
        else:
            raise DeliveryError("Missing or incorrect storage receipt")
    return bool(claims)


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
            if await deliver(self.spool, self.signer, exchange):
                continue
            if self.changed.is_set():
                continue
            if held := self.spool.claims(1, held=True):
                # One outstanding proof. Any committed arrival can preempt
                # it, including a delete of a slot in the outstanding page.
                claim, = held
                count = str(self.spool.waiting()).encode()
                page = CONFIRM + count + b" " + encode(self.spool.signed(claim))
                stored = receipt(page, b"stored")
                interrupted = receipt(page, b"interrupted")
                writer.write(page + b"\n")
                del page
                await writer.drain()
                async with asyncio.TaskGroup() as tasks:
                    answer = tasks.create_task(reader.readline())
                    wake = tasks.create_task(self.changed.wait())
                    await asyncio.wait((answer, wake), return_when=asyncio.FIRST_COMPLETED)
                    wake.cancel()
                    if not answer.done():
                        writer.write(INTERRUPT)
                        await writer.drain()
                reply = answer.result()
                if not reply:
                    return
                if reply == stored:
                    self.spool.finish(claim, b"stored")
                elif reply != interrupted or not self.changed.is_set():
                    raise DeliveryError("Missing or incorrect confirmation receipt")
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
