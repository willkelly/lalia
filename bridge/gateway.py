"""Receive Discord guild messages on Python 3.11+. The spool owns durable history."""

import asyncio
from collections import deque
from collections.abc import Callable
from concurrent.futures import Future
from contextlib import closing, suppress
from datetime import datetime
from email.utils import parsedate_to_datetime
import http.client
import json
import logging
import math
import random
import re
import time
from urllib.parse import quote

from websockets.exceptions import ConnectionClosed, WebSocketException
from websockets.legacy.client import Connect

if __package__:
    from .channels import (
        CHANNEL_NAME_CHANGE, ChannelTitles, discord_id, milliseconds, webhook_echo)
else:
    from channels import (
        CHANNEL_NAME_CHANGE, ChannelTitles, discord_id, milliseconds, webhook_echo)


class GatewayError(Exception):
    """Safe to report without disclosing Discord or spool data."""


class _Closed(GatewayError):
    """Discord does not let the bot read this, or has it no more."""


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


_REFUSED = {
    401: "Discord does not accept the bot token",
    403: "The bot may not read a channel. It needs View Channel and Read Message History",
    404: "Discord does not know a channel, or the bot is not on its server",
}


# What tell can say. None of it is about a message.
NO_HISTORY = "no history"
WAITING = "waiting"
LEFT = "left"


def _pause(failures):
    """Seconds to wait after so many failures in a row."""
    return min(2 ** (failures - 1), 120)


class _Wait:
    """No wait that a person could notice is silent. Several in a row are told once."""

    def __init__(self, sleep, tell):
        self.sleep = sleep
        self.tell = tell
        self.told = False

    async def __call__(self, delay):
        if delay > 5 and not self.told:
            self.told = True
            self.tell(WAITING)
        await self.sleep(delay)


class _Rest:
    def __init__(self, token, request=_request, sleep=asyncio.sleep, tell=lambda what: None):
        self.token = token
        self.request = request
        self.sleep = _Wait(sleep, tell)
        self.lock = asyncio.Lock()
        self.next_request = 0

    async def dated(self, path):
        """The answer, and when Discord gave it: the end of the second that it
        names, in ms. Our own clock could let in what is older than a right."""
        data, headers = await self.answer(path)
        try:
            answered = parsedate_to_datetime(headers["Date"])
        except (KeyError, TypeError, ValueError):
            raise GatewayError("Discord did not name the time") from None
        return data, (int(answered.timestamp()) + 1) * 1000

    async def get(self, path, *, message=False):
        return (await self.answer(path, message=message))[0]

    async def answer(self, path, *, message=False):
        # One conservative bucket for the whole bot, including global 429s.
        failures = 0
        async with self.lock:
            while True:
                wait = self.next_request - time.monotonic()
                if wait > 0:
                    await self.sleep(wait)
                try:
                    async with asyncio.timeout(30):
                        status, headers, body = await asyncio.to_thread(
                            self.request, self.token, path)
                except (OSError, TimeoutError, http.client.HTTPException):
                    status = None
                if status is None or status >= 500:
                    # No connection, or a fault at Discord. Both end by themselves.
                    failures += 1
                    await self.sleep(_pause(failures))
                    continue
                delay = 1 / 50
                if headers.get("X-RateLimit-Remaining") == "0":
                    delay = max(delay, _seconds(headers.get("X-RateLimit-Reset-After", 1), 300))
                if status == 429:
                    # Discord names the time. It refuses for longer if asked before.
                    retry = headers.get("Retry-After")
                    if retry is None:
                        retry = json.loads(body)["retry_after"]
                    delay = max(delay, _seconds(retry, 86400))
                self.next_request = time.monotonic() + delay
                if status == 429:
                    continue
                self.sleep.told = False
                if status == 404 and message:
                    error = json.loads(body)
                    if (isinstance(error, dict) and type(error.get("code")) is int
                            and error["code"] == 10008):
                        return None, headers  # Unknown Message, not e.g. Unknown Channel.
                if status in (403, 404):
                    raise _Closed(_REFUSED[status])
                if status != 200:
                    raise GatewayError(_REFUSED.get(status, "Discord GET failed"))
                data = json.loads(body)
                if message and not isinstance(data, dict):
                    raise GatewayError("Invalid Discord message response")
                return data, headers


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
# These are only hints: what they say is not used, but Discord is asked for its
# list again. The first can give the bot a right, or take it and give it back.
# What was written in between is told to nobody, so all is read again, as in a
# new session. Of members, a bot without that intent hears only about itself.
_RIGHTS = {"CHANNEL_CREATE", "CHANNEL_UPDATE", "THREAD_LIST_SYNC", "GUILD_ROLE_UPDATE",
           "GUILD_MEMBER_UPDATE", "GUILD_CREATE"}
_HINTS = {"CHANNEL_DELETE", "THREAD_CREATE", "THREAD_UPDATE", "THREAD_DELETE", "GUILD_DELETE"}
_INTENTS = (1 << 9) | (1 << 15)  # GUILD_MESSAGES | MESSAGE_CONTENT
# The close codes that a new try cannot cure. Without message content, Discord
# would send every text empty, so nothing may be read then.
_CLOSED = {
    4004: _REFUSED[401],
    4014: "Message Content Intent is off for this bot. Switch it on in Discord's "
          "developer portal, on the page Bot, and start again",
    **dict.fromkeys(range(4010, 4014), "Discord rejected Gateway configuration"),
}
_ORIGIN = "wss://gateway.discord.gg"
_BATCH = 200  # Known IDs per reconciliation transaction, not a history limit.


class _Gateway:
    def __init__(self, token, guild, channels, rest, connect=_connect, sleep=asyncio.sleep,
                 *, channel_titles=False, full_history=False, tell=lambda what: None,
                 places=None):
        self.places = places
        self.survey = asyncio.Event()
        self.heard = set()  # Channels that asked for a survey since the last hint.
        self.token = token
        self.tell = tell
        self.guild = guild
        self.channels = channels
        self.full_history = full_history
        self.titles = ChannelTitles() if channel_titles else None
        self.rest = rest
        self.connect = connect
        self.sleep = _Wait(sleep, tell)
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
        self.sleep.told = False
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
            self.fence()
        # Discord replays missed dispatches *before* RESUMED. Use updates
        # as hints only: a replayed name may no longer be the current one.
        elif self.titles and name == "RESUMED":
            self.titles.resume()
        elif (self.titles and name in ("CHANNEL_UPDATE", "THREAD_UPDATE")
              and data.get("guild_id") == self.guild and data.get("id") in self.channels
              and "name" in data):
            self.titles.refresh(data["id"], data["name"])
        elif self.places and name in _RIGHTS | _HINTS:
            key = "id" if name in {"GUILD_CREATE", "GUILD_DELETE"} else "guild_id"
            if data.get(key) == self.guild:
                self.heard.clear()
                self.fence() if name in _RIGHTS else self.survey.set()
        elif (self.places and name in _EVENTS and data.get("guild_id") == self.guild
              and data.get("channel_id") not in self.channels):
            # Its messages are read from its line on, this one too.
            if data.get("channel_id") not in self.heard:
                self.heard.add(data.get("channel_id"))
                self.survey.set()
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

    def fence(self):
        """Between sessions. If the queue is full the consumer inserts it as
        soon as it frees the first slot."""
        self.ready_pending = self.ready_pending or self.events.full()
        if not self.ready_pending:
            self.events.put_nowait(("READY", None))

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
            # GUILDS for channel/thread updates
            intents = _INTENTS | (1 if self.titles or self.places else 0)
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
                starts = info["session_start_limit"]
                if starts["remaining"] <= 0:
                    await self.sleep(_seconds(starts["reset_after"] / 1000 + 1, 2 * 86400))
                    continue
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
                if code in _CLOSED:
                    raise GatewayError(_CLOSED[code]) from None
                if code in (4007, 4009):
                    self.session = None
                if code == 4008:
                    delay = 60
            except (_Reconnect, OSError, TimeoutError, WebSocketException):
                pass
            failures = 1 if time.monotonic() - start >= 120 else failures + 1
            await self.sleep(max(delay, _pause(failures)))


class _Collector:
    def __init__(self, gateway, spool, notify, owner, look=False):
        self.gateway = gateway
        self.look = look  # Costs one more request for each channel and session.
        self.spool = spool
        self.notify = notify
        self.owner = owner
        self.ready = gateway.survey
        self.through = None
        self.fresh = False  # Whether a session began since the last survey.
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
        if (not await self.call(self.spool.ingest, channel, full, through=through)
                and not await self.call(self.spool.unreadable, channel, full["id"], through)):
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
        return meta

    async def look_for_history(self, channel, meta):
        """Without the right to read it, Discord answers with an empty page."""
        newest = meta.get("last_message_id")
        if self.look and newest is not None:
            page, _ = await self.page(channel, f"before={int(_id(newest)) + 1}")
            if not page:
                self.look = False  # Once is enough, for all channels.
                self.gateway.tell(NO_HISTORY)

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
        if channel not in self.gateway.channels:
            places = self.gateway.places
            _, moment = await self.gateway.rest.dated(f"/channels/{channel}/messages?limit=1")
            line = await self.call(places.allowed, channel, moment, write=False)
            # The message that began a thread may be on its way to us as an event.
            # What answers it must not be written before it is known.
            if parent := await self.call(places.begun_in, channel, write=False):
                if beginning := await self.fetch(parent, channel):
                    await self.store_fetch(parent, beginning)
            # From here on live events count, so the pages below miss nothing.
            self.gateway.channels[channel] = line
        baseline = 0 if self.gateway.full_history else int(self.gateway.channels[channel])
        before = "0"
        generation = revisit = None
        while True:
            if generation is not self.generation:
                generation = self.generation
                # History messages can omit guild_id. Verify the channel
                # itself before requesting any messages, including threads.
                await self.look_for_history(channel, await self.metadata(channel))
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
            # What came live waited for this: only now is it known what a thread
            # began with.
            if after is None and self.gateway.places:
                await self.call(self.gateway.places.reached, channel)
            if after is None and before == "0" and revisit is None and pending is None:
                return
            yield True

    async def survey(self):
        """What Discord lists now, and the threads that may have been written in
        and archived before we asked."""
        rest, places = self.gateway.rest, self.gateway.places
        try:
            listed, moment = await rest.dated(f"/guilds/{self.gateway.guild}/channels")
            await self.call(places.begin, moment, write=False)
            threads = (await rest.get(f"/guilds/{self.gateway.guild}/threads/active"))["threads"]
        except _Closed:
            self.gateway.tell(LEFT)
            return []
        found = await self.call(places.listed, listed, threads)
        for parent in await self.call(places.parents, write=False):
            with suppress(_Closed):
                found += await self.archived(parent)
        return found

    async def archived(self, parent):
        """Discord gives them by the time of archiving, the newest first."""
        places = self.gateway.places
        found, before = [], ""
        while True:
            page, moment = await self.gateway.rest.dated(
                f"/channels/{parent}/threads/archived/public?{before}limit=100")
            line = await self.call(places.allowed, parent, moment, write=False)
            found += await self.call(places.listed, [], page["threads"])
            if not page["has_more"]:
                return found
            last = page["threads"][-1]["thread_metadata"]["archive_timestamp"]
            if datetime.fromisoformat(last).timestamp() * 1000 < milliseconds(line):
                return found
            before = f"before={quote(last)}&"

    async def history(self):
        channels = {}
        while True:
            if not channels:
                await self.ready.wait()
            if self.ready.is_set():
                self.ready.clear()
                fresh, self.fresh = self.fresh, False
                if self.through is None and not fresh:
                    continue  # The first session is about to begin.
                if fresh:
                    self.through = self.watermark
                    self.generation = object()
                    for channel in self.gateway.channels:
                        if channel not in channels:
                            channels[channel] = self.channel(channel)
                if self.gateway.places:
                    async with self.turn:
                        for channel in await self.survey():
                            if channel not in self.gateway.channels:
                                channels.setdefault(channel, self.channel(channel))
            for channel in list(channels):
                async with self.turn:
                    try:
                        more = await anext(channels[channel], False)
                    except _Closed:
                        if not self.gateway.places:
                            raise
                        # Nothing is hidden. The next survey tries it again.
                        self.gateway.channels.pop(channel, None)
                        self.gateway.revisiting.pop(channel, None)
                        more = False
                    if not more:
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
                self.fresh = True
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
                    try:
                        full = await self.fetch(channel, message_id)
                        closed = False
                    except _Closed:
                        if not self.gateway.places:
                            raise
                        closed = True
                    if not closed and self.gateway.arrivals.get((channel, message_id)) is data:
                        if full is None:
                            await self.call(self.spool.delete, channel, ids)
                        else:
                            await self.store_fetch(channel, full)
            for mid in ids:
                if self.gateway.arrivals.get((channel, mid)) is data:
                    del self.gateway.arrivals[channel, mid]


async def collect(token: str, guild: str, baselines: dict[str, str], spool,
                  notify: Callable[[], None], *, channel_titles=False, full_history=False,
                  tell: Callable[[str], None] | None = None, places=None):
    """Run until cancelled or failed. Baseline keys are the entire allowlist,
    unless there are places: then they say what is read, and from which line on.

    Spool calls and notify run on the caller's event loop. Only committed
    REST pages may advance the durable history boundaries.

    Each fresh READY (not RESUMED) reconciles previously collected live
    messages above each exclusive baseline alongside forward catch-up.
    Full history includes all IDs and also walks backwards from the newest page.
    tell gets NO_HISTORY if a channel that had messages shows none of them, and
    WAITING before the first wait of more than a few seconds. It runs in another thread.
    """
    if not isinstance(token, str) or not token or any(not 33 <= ord(c) <= 126 for c in token):
        raise GatewayError("Invalid Discord bot token")
    look, tell = tell is not None, tell or (lambda what: None)
    gateway = _Gateway(token, _id(guild), {} if places else _channels(baselines),
                       _Rest(token, tell=tell), places=places,
                       channel_titles=channel_titles, full_history=full_history,
                       tell=tell)
    await _run(gateway, spool, notify, look=look)


async def _run(gateway, spool, notify, *, look=False):
    owner = asyncio.get_running_loop()
    collector = _Collector(gateway, spool, notify, owner, look)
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
