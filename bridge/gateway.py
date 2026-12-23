"""Receive Discord guild messages on Python 3.11+. The spool owns durable history."""

import asyncio
from collections import deque
from collections.abc import Callable
from concurrent.futures import Future
from contextlib import closing
import http.client
import json
import logging
import math
import random
import re
import time

from websockets.exceptions import ConnectionClosed
from websockets.legacy.client import Connect

if __package__:
    from .channels import CHANNEL_NAME_CHANGE, ChannelTitles, discord_id, webhook_echo
else:
    from channels import CHANNEL_NAME_CHANGE, ChannelTitles, discord_id, webhook_echo


class GatewayError(Exception):
    """Safe to report without disclosing Discord or spool data."""


def _id(value):
    try:
        return discord_id(value)
    except ValueError as error:
        raise GatewayError(str(error)) from None


def _channels(baselines):
    if not isinstance(baselines, dict) or not baselines:
        raise GatewayError("Discord channel baselines required")
    return {_id(key): _id(value) for key, value in baselines.items()}


def _seconds(value, maximum):
    delay = float(value)
    if not math.isfinite(delay) or not 0 < delay <= maximum:
        raise GatewayError("Invalid Discord interval")
    return delay


def _request(token, path, connection=http.client.HTTPSConnection):
    # http.client performs one request, with neither redirects nor proxy discovery.
    with closing(connection("discord.com", timeout=20)) as client:
        client.request("GET", "/api/v10" + path, headers={
            "Authorization": "Bot " + token,
            "User-Agent": "DiscordBot (https://discord.com/developers, Lalia-1.0)",
        })
        with client.getresponse() as response:
            limit = 16 * 1024 * 1024
            body = response.read(limit + 1)
            if len(body) > limit:
                raise GatewayError("Oversized Discord response")
            return response.status, response.headers, body


class _Rest:
    def __init__(self, token, request=_request, sleep=asyncio.sleep):
        self.token = token
        self.request = request
        self.sleep = sleep
        self.lock = asyncio.Lock()
        self.next_request = 0

    async def get(self, path, *, message=False):
        # One conservative bucket for the whole bot, including global 429s.
        async with self.lock:
            for _ in range(4):
                wait = self.next_request - time.monotonic()
                if wait > 0:
                    await self.sleep(wait)
                async with asyncio.timeout(30):
                    status, headers, body = await asyncio.to_thread(self.request, self.token, path)
                delay = 1 / 50
                if headers.get("X-RateLimit-Remaining") == "0":
                    delay = max(delay, _seconds(headers.get("X-RateLimit-Reset-After", 1), 300))
                if status == 429:
                    retry = headers.get("Retry-After")
                    if retry is None:
                        retry = json.loads(body)["retry_after"]
                    delay = max(delay, _seconds(retry, 300))
                self.next_request = time.monotonic() + delay
                if status == 429:
                    continue
                if status == 404 and message:
                    error = json.loads(body)
                    if (isinstance(error, dict) and type(error.get("code")) is int
                            and error["code"] == 10008):
                        return None  # Unknown Message, not e.g. Unknown Channel.
                if status != 200:
                    raise GatewayError("Discord GET failed")
                data = json.loads(body)
                if message and not isinstance(data, dict):
                    raise GatewayError("Invalid Discord message response")
                return data
            await self.sleep(delay)
            raise GatewayError("Discord rate limit persisted")


class _Socket(Connect):
    def handle_redirect(self, uri):
        raise GatewayError("Discord Gateway redirect refused")


def _connect(url):
    # WebSocket debug logging includes the IDENTIFY frame and message contents.
    logger = logging.Logger("bridge.gateway")
    logger.disabled = True
    return _Socket(url, logger=logger, open_timeout=20, close_timeout=3,
                   ping_interval=None, max_size=16 * 1024 * 1024)


def _gateway_url(url):
    if not re.fullmatch(r"wss://gateway(?:-[a-z0-9]+)*\.discord\.gg/?", url):
        raise GatewayError("Unexpected Discord Gateway URL")
    return url.rstrip("/") + "/?v=10&encoding=json"


class _Reconnect(Exception):
    pass


_EVENTS = {"MESSAGE_CREATE", "MESSAGE_UPDATE", "MESSAGE_DELETE", "MESSAGE_DELETE_BULK"}
_INTENTS = (1 << 9) | (1 << 15)  # GUILD_MESSAGES | MESSAGE_CONTENT
_ORIGIN = "wss://gateway.discord.gg"
_BATCH = 200  # Known IDs per reconciliation transaction, not a history limit.


class _Gateway:
    def __init__(self, token, guild, channels, rest, connect=_connect, sleep=asyncio.sleep,
                 *, channel_titles=False, full_history=False):
        self.token = token
        self.guild = guild
        self.channels = channels
        self.full_history = full_history
        self.titles = ChannelTitles() if channel_titles else None
        self.rest = rest
        self.connect = connect
        self.sleep = sleep
        self.events = asyncio.Queue(maxsize=1024)
        self.ready_pending = False
        self.arrivals = {}
        self.revisiting = {}
        self.url = _gateway_url(_ORIGIN)
        self.session = None
        self.application = None
        self.sequence = None
        self.next_identify = 0

    def dispatch(self, frame):
        name, data, seq = frame["t"], frame["d"], frame["s"]
        if type(seq) is not int or seq < 0:
            raise GatewayError("Invalid Gateway sequence")
        if name == "READY":
            application = _id(data["application"]["id"])
            if self.application is not None and application != self.application:
                raise GatewayError("Discord application changed")
            self.application = application
            self.url = _gateway_url(data["resume_gateway_url"])
            self.session = data["session_id"]
            if not isinstance(self.session, str) or not self.session:
                raise GatewayError("Invalid Gateway session")
            if self.titles:
                self.titles.reset()
            # Place a fence between sessions. If the queue is full the
            # consumer inserts it as soon as it frees the first slot.
            self.ready_pending = self.events.full()
            if not self.ready_pending:
                self.events.put_nowait((name, None))
        # Discord replays missed dispatches *before* RESUMED. Use updates
        # as hints only: a replayed name may no longer be the current one.
        elif self.titles and name == "RESUMED":
            self.titles.resume()
        elif (self.titles and name in ("CHANNEL_UPDATE", "THREAD_UPDATE")
              and data.get("guild_id") == self.guild and data.get("id") in self.channels
              and "name" in data):
            self.titles.refresh(data["id"], data["name"])
        elif (name in _EVENTS and data.get("guild_id") == self.guild
              and data.get("channel_id") in self.channels):
            channel = data["channel_id"]
            baseline = 0 if self.full_history else int(self.channels[channel])
            if name == "MESSAGE_DELETE_BULK":
                if not isinstance(data["ids"], list):
                    raise GatewayError("Invalid Discord bulk deletion")
                ids = [mid for mid in data["ids"] if int(_id(mid)) > baseline]
                data = {**data, "ids": ids}
            else:
                ids = [data["id"]] if int(_id(data["id"])) > baseline else []
            if ids:
                if self.events.full():
                    # Resume from the last accepted dispatch, never past this one.
                    raise _Reconnect
                if (self.titles and name == "MESSAGE_CREATE"
                        and type(data.get("type")) is int and data["type"] == CHANNEL_NAME_CHANGE):
                    self.titles.refresh(channel)
                for mid in ids:
                    # Protect queued events as well as ones committed
                    # during a probe, even if the payload did not change.
                    self.arrivals[channel, mid] = data
                    if channel in self.revisiting:
                        self.revisiting[channel].discard(mid)
                self.events.put_nowait((name, data))
        self.sequence = seq

    async def listen(self, ws):
        async with asyncio.timeout(20):
            hello = json.loads(await ws.recv())
        if hello["op"] == 7:
            raise _Reconnect
        if hello["op"] != 10:
            raise GatewayError("Expected Gateway Hello")
        interval = _seconds(hello["d"]["heartbeat_interval"], 120_000) / 1000
        loop = asyncio.get_running_loop()
        heartbeat = loop.time() + random.random() * interval
        awaiting_ack = False
        sent = deque(maxlen=120)

        async def send(op, data):
            if len(sent) == sent.maxlen and loop.time() - sent[0] < 60:
                raise GatewayError("Gateway send limit reached")
            sent.append(loop.time())
            async with asyncio.timeout(10):
                await ws.send(json.dumps({"op": op, "d": data}))

        if self.session is None:
            self.next_identify = time.monotonic() + 5
            intents = _INTENTS | (1 if self.titles else 0)  # GUILDS for channel/thread updates
            await send(2, {"token": self.token, "intents": intents,
                           "properties": {"os": "linux", "browser": "lalia", "device": "lalia"}})
        else:
            await send(6, {"token": self.token, "session_id": self.session, "seq": self.sequence})

        # Time out the receive, not the queue consumer. recv() is cancellable
        # without losing the next frame. Check the deadline even under load.
        ready_by = loop.time() + 60
        while True:
            if loop.time() >= ready_by:
                raise _Reconnect
            if loop.time() >= heartbeat:
                if awaiting_ack:
                    raise _Reconnect
                await send(1, self.sequence)
                awaiting_ack = True
                heartbeat = loop.time() + interval
            try:
                async with asyncio.timeout_at(min(heartbeat, ready_by)):
                    frame = json.loads(await ws.recv())
            except TimeoutError:
                continue
            op = frame["op"]
            if op == 0:
                self.dispatch(frame)
                if frame["t"] in ("READY", "RESUMED"):
                    ready_by = math.inf
            elif op == 1:
                await send(1, self.sequence)
                awaiting_ack = True
            elif op == 7:
                raise _Reconnect
            elif op == 9:
                if frame["d"] is not True:
                    self.session = None
                raise _Reconnect
            elif op == 11:
                awaiting_ack = False

    async def run(self):
        failures = 0
        while True:
            if self.session is None:
                self.sequence = None
                wait = self.next_identify - time.monotonic()
                if wait > 0:
                    await self.sleep(wait)
                info = await self.rest.get("/gateway/bot")
                if info["session_start_limit"]["remaining"] <= 0:
                    raise GatewayError("Discord session starts exhausted")
                if info["url"] not in (_ORIGIN, _ORIGIN + "/"):
                    raise GatewayError("Unexpected initial Gateway URL")
                self.url = _gateway_url(_ORIGIN)
            start = time.monotonic()
            delay = random.uniform(1, 5)
            try:
                async with self.connect(self.url) as ws:
                    try:
                        await self.listen(ws)
                    except (_Reconnect, TimeoutError):
                        # Closing normally (1000/1001) invalidates the session.
                        await ws.close(code=4000)
                        raise
            except ConnectionClosed as error:
                code = error.rcvd.code if error.rcvd else None
                if code == 4004 or code in range(4010, 4015):
                    raise GatewayError("Discord rejected Gateway configuration") from None
                if code in (4007, 4009):
                    self.session = None
                if code == 4008:
                    delay = 60
            except (_Reconnect, OSError, TimeoutError):
                pass
            failures = 1 if time.monotonic() - start >= 120 else failures + 1
            if failures > 5:
                raise GatewayError("Repeated Discord Gateway disconnects")
            await self.sleep(max(delay, 2 ** (failures - 1)))


class _Collector:
    def __init__(self, gateway, spool, notify, owner):
        self.gateway = gateway
        self.spool = spool
        self.notify = notify
        self.owner = owner
        self.ready = asyncio.Event()
        self.turn = asyncio.Lock()

    async def call(self, method, *args, write=True, **kwargs):
        # SQLite and the outbox wakeup belong to the caller's event loop.
        async def invoke():
            result = method(*args, **kwargs)
            if write and result is not False:
                self.notify()
            return result

        return await asyncio.wrap_future(asyncio.run_coroutine_threadsafe(invoke(), self.owner))

    def check(self, channel, message):
        if (message["channel_id"] != channel or
                message.get("guild_id", self.gateway.guild) != self.gateway.guild):
            raise GatewayError("Unexpected Discord message")
        return _id(message["id"])

    async def page(self, channel, query):
        suffix = f"{query}&" if query else ""
        page = await self.gateway.rest.get(f"/channels/{channel}/messages?{suffix}limit=100")
        if not isinstance(page, list) or len(page) > 100:
            raise GatewayError("Invalid Discord history page")
        ids = {int(self.check(channel, item)) for item in page}
        if len(ids) != len(page):
            raise GatewayError("Duplicate Discord history ID")
        return page, ids

    async def fetch(self, channel, message_id):
        full = await self.gateway.rest.get(
            f"/channels/{channel}/messages/{message_id}", message=True)
        if full is not None and self.check(channel, full) != message_id:
            raise GatewayError("Unexpected Discord message ID")
        return full

    async def store_fetch(self, channel, full, through=None):
        if not await self.call(self.spool.ingest, channel, full, through=through):
            raise GatewayError("Incomplete Discord message")

    async def reconcile(self, channel, baseline, through):
        # Complete the interrupted tail first. Wrap exactly once so this
        # READY also checks everything visited before the disconnect.
        start = await self.call(self.spool.sweep_high, channel, write=False)
        floor = int(baseline) + 1
        if start < floor:
            await self.call(self.spool.finish_batch, channel, None, [], through, write=False)
            start = 2**64 - 1
        for low, high in ((floor, start), (max(floor, start + 1), 2**64 - 1)):
            async for step in self.reconcile_range(channel, low, high, through):
                yield step

    async def reconcile_range(self, channel, floor, high, through):
        # Walk the live index, not just the REST cursor. A Gateway-only row
        # may be above it, even when no forward page has ever committed.
        while high >= floor:
            rows = await self.call(self.spool.known_page, channel, floor, high, _BATCH, write=False)
            if not rows:
                if high != 2**64 - 1:
                    await self.call(self.spool.finish_batch, channel, None, [], through, write=False)
                return
            high = int(rows[-1][0]) - 1
            known = [mid for mid, seq in rows if seq <= through
                     and (channel, mid) not in self.gateway.arrivals]
            del rows
            if not known:
                await self.call(self.spool.finish_batch, channel, high if high >= floor else None,
                                [], through, write=False)
                yield True
                continue
            gaps = self.gateway.revisiting[channel] = set(known)
            before = min(int(_id(known[0])) + 1, 2**64 - 1)
            for index in range(_BATCH // 100):
                if index:
                    yield True
                page, ids = await self.page(channel, f"before={before}")
                if ids and max(ids) >= before:
                    raise GatewayError("Invalid Discord history range")
                matches = [item for item in page if item["id"] in gaps]
                if matches:
                    await self.call(self.spool.catch_up, channel, matches,
                                    advance=False, through=through)
                    gaps.difference_update(item["id"] for item in matches)
                del page, matches  # Don't hold responses across channels.
                if len(ids) < 100 or min(ids) <= int(known[-1]):
                    break
                before = min(ids)
            else:
                # Intervening, previously unknown messages filled the pages.
                # Pick up the unexamined suffix in the next indexed batch.
                high = max(high, before - 1)

            # Even an empty 200 proves nothing. Only individual Unknown
            # Message responses count, and only after every probe in this
            # batch succeeds. Give other channels a turn after each GET.
            deleted = []
            for mid in known:
                if int(mid) <= high or mid not in gaps:
                    continue
                yield True
                if mid not in gaps:
                    continue
                full = await self.fetch(channel, _id(mid))
                if mid in gaps:  # A live event supersedes either GET outcome.
                    if full is None:
                        deleted.append(mid)
                    else:
                        await self.store_fetch(channel, full, through)
                del full
            del self.gateway.revisiting[channel]
            deleted = [mid for mid in deleted if mid in gaps]
            await self.call(self.spool.finish_batch, channel, high if high >= floor else None,
                            deleted, through, write=bool(deleted))
            yield True

    async def metadata(self, channel):
        titles = self.gateway.titles
        if titles:
            titles.begin(channel)
        try:
            meta = await self.gateway.rest.get(f"/channels/{channel}")
            if meta["id"] != channel or meta.get("guild_id") != self.gateway.guild:
                raise GatewayError("Channel outside configured guild")
        except BaseException:
            if titles:
                titles.abort(channel)
            raise
        if titles and titles.finish(channel, meta.get("name")):
            await self.call(self.spool.observe_title, channel, meta["name"],
                            time.time_ns() // 1_000_000, fresh=True)

    async def refresh_titles(self):
        titles = self.gateway.titles
        while True:
            await titles.changed.wait()
            # Share history turns: at most one metadata GET per turn, and
            # let a fresh READY or initial GET subsume queued refreshes.
            async with self.turn:
                if (channel := titles.next_channel()) is not None:
                    await self.metadata(channel)

    async def channel(self, channel):
        """At most one page in each direction and one sweep step per turn."""
        baseline = 0 if self.gateway.full_history else int(self.gateway.channels[channel])
        before = "0"
        generation = revisit = None
        while True:
            if generation is not self.generation:
                generation = self.generation
                # History messages can omit guild_id. Verify the channel
                # itself before requesting any messages, including threads.
                await self.metadata(channel)
                if self.gateway.full_history:
                    before = await self.call(self.spool.before, channel, write=False)
                cursor = await self.call(self.spool.cursor, channel, write=False)
                after = max(baseline, int(_id(cursor)) if cursor != "0" else 0) or None
                if before is None:
                    after = None  # The first descending page also starts the forward walk.
                # Coalesce fresh READYs without repeatedly abandoning the
                # oldest rows of a long-running sweep.
                pending = self.reconcile(channel, baseline, self.through)
            if after is not None:
                page, ids = await self.page(channel, f"after={after}")
                if ids and min(ids) <= after:
                    raise GatewayError("Invalid Discord history range")
                # Don't commit a stale response or advance past an event
                # still queued for the writer. Resume at the durable prefix.
                waiting = min((mid for mid in ids if (channel, str(mid)) in self.gateway.arrivals),
                              default=None)
                if waiting is not None:
                    page = [item for item in page if int(item["id"]) < waiting]
                if page:
                    await self.call(self.spool.catch_up, channel, page, through=self.through)
                    after = max(int(item["id"]) for item in page)
                if waiting is None and len(ids) < 100:
                    after = None
                del page, ids
            if before != "0":
                page, ids = await self.page(channel, f"before={before}" if before else "")
                if before and ids and max(ids) >= int(before):
                    raise GatewayError("Invalid Discord history range")
                waiting = max((mid for mid in ids if (channel, str(mid)) in self.gateway.arrivals),
                              default=None)
                if waiting is not None:
                    page = [item for item in page if int(item["id"]) > waiting]
                if page or waiting is None:
                    await self.call(self.spool.older, channel, before, page, self.through)
                    before = str(min(int(item["id"]) for item in page)) if page else "0"
                del page, ids
            if revisit is None:
                revisit, pending = pending, None
            if revisit is not None and not await anext(revisit, False):
                revisit = None
            if after is None and before == "0" and revisit is None and pending is None:
                return
            yield True

    async def history(self):
        channels = {}
        while True:
            if not channels:
                await self.ready.wait()
            if self.ready.is_set():
                self.ready.clear()
                self.through = self.watermark
                self.generation = object()
                for channel in self.gateway.channels:
                    if channel not in channels:
                        channels[channel] = self.channel(channel)
            for channel in list(channels):
                async with self.turn:
                    if not await anext(channels[channel], False):
                        del channels[channel]

    async def live(self):
        while True:
            name, data = await self.gateway.events.get()
            if self.gateway.ready_pending:
                self.gateway.events.put_nowait(("READY", None))
                self.gateway.ready_pending = False
            if name == "READY":
                # Include queued writes and any in-flight REST response
                # from the lost session. Later live writes skip this sweep.
                async with self.turn:
                    await self.call(self.spool.identify, self.gateway.application, write=False)
                    self.watermark = await self.call(self.spool.watermark, write=False)
                self.ready.set()
                continue
            channel = data["channel_id"]
            ids = data["ids"] if name == "MESSAGE_DELETE_BULK" else [data["id"]]
            if name in ("MESSAGE_DELETE", "MESSAGE_DELETE_BULK"):
                await self.call(self.spool.delete, channel, ids)
            elif not webhook_echo(data, self.gateway.application):
                message_id = data["id"]
                # Updates may omit fields that didn't change, including
                # webhook identity. Never infer origin from the username.
                partial = name == "MESSAGE_UPDATE" and (
                    not {"author", "content", "timestamp", "edited_timestamp", "attachments",
                         "webhook_id"}.issubset(data)
                    or data["webhook_id"] is not None and "application_id" not in data)
                present = not partial and await self.call(self.spool.ingest, channel, data)
                if not present:
                    full = await self.fetch(channel, message_id)
                    if self.gateway.arrivals.get((channel, message_id)) is data:
                        if full is None:
                            await self.call(self.spool.delete, channel, ids)
                        else:
                            await self.store_fetch(channel, full)
            for mid in ids:
                if self.gateway.arrivals.get((channel, mid)) is data:
                    del self.gateway.arrivals[channel, mid]


async def collect(token: str, guild: str, baselines: dict[str, str], spool,
                  notify: Callable[[], None], *, channel_titles=False, full_history=False):
    """Run until cancelled or failed. Baseline keys are the entire allowlist.

    Spool calls and notify run on the caller's event loop. Only committed
    REST pages may advance the durable history boundaries.

    Each fresh READY (not RESUMED) reconciles previously collected live
    messages above each exclusive baseline alongside forward catch-up.
    Full history includes all IDs and also walks backwards from the newest page.
    """
    if not isinstance(token, str) or not token or any(not 33 <= ord(c) <= 126 for c in token):
        raise GatewayError("Invalid Discord bot token")
    gateway = _Gateway(token, _id(guild), _channels(baselines), _Rest(token),
                       channel_titles=channel_titles, full_history=full_history)
    await _run(gateway, spool, notify)


async def _run(gateway, spool, notify):
    owner = asyncio.get_running_loop()
    collector = _Collector(gateway, spool, notify, owner)
    stop = Future()

    async def network():
        try:
            async with asyncio.TaskGroup() as group:
                group.create_task(gateway.run())
                group.create_task(collector.history())
                group.create_task(collector.live())
                if gateway.titles:
                    group.create_task(collector.refresh_titles())
                await asyncio.wrap_future(stop)
        except asyncio.CancelledError:
            return
        except ExceptionGroup as errors:
            # Don't pass transport, JSON or storage exceptions (or their
            # tracebacks) across the thread boundary.
            for error in errors.exceptions:
                if isinstance(error, GatewayError):
                    return str(error)
            return "Discord collection failed"

    # Even a synchronous, slow spool commit must not starve the Gateway.
    worker = owner.run_in_executor(None, asyncio.run, network())
    try:
        failure = await asyncio.shield(worker)
    except asyncio.CancelledError:
        stop.cancel()
        await worker
        raise
    raise GatewayError(failure or "Discord collection stopped")
