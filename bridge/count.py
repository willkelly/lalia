"""What the bot can read on a Discord server, counted. Python 3.11+, nothing to install.

    python3 -B bridge/count.py [all]

It asks for the server's ID and the bot's token, and only reads. It keeps
nothing, on the disk or elsewhere: each page of messages is counted and
forgotten. At most 1,000 messages of each channel and thread, or all of them.
It prints names of channels and numbers: no text, no person, no name of a
thread (that is often the text of a message), no ID and no token.
"""

from collections import Counter
import getpass
import http.client
import json
import math
import sys
import time
from urllib.parse import quote

if __package__:
    from . import rights
    from .channels import discord_id, shown_name
    from .inbox import ODD, origin
    from .places import _FORUM, _PRIVATE_THREAD, _TALK, _private
else:
    import rights
    from channels import discord_id, shown_name
    from inbox import ODD, origin
    from places import _FORUM, _PRIVATE_THREAD, _TALK, _private


FEW = 1000
_TRIES = 6  # In a row, without an answer: 31 seconds of waiting.
_HEADING = 4  # Of channels. Nobody writes there.
_VOICE = {2, 13}  # These have no threads.
_COPY = 21  # A thread's copy of the message that began it. The bridge leaves it out.


class Closed(Exception):
    """The bot may not read this."""


class Stop(Exception):
    """A fixed sentence of ours, never one of Discord's."""


def _seconds(named):
    if not 0 <= (seconds := float(named)) <= 86400:
        raise Stop("Discord named a wait that cannot be right.")
    return seconds


class Reader:
    """One question after the other, as slowly as Discord wants it."""

    def __init__(self, token, tell, request, sleep, clock):
        self._token, self._request, self._sleep = token, request, sleep
        self.tell, self.clock = tell, clock
        self.asked = self.refused = self.waits = 0
        self.waited = self.longest = 0.0
        self._next = clock()

    def _wait(self, seconds):
        if seconds <= 0:
            return
        if seconds > 0.1:
            self.waits += 1
            self.waited += seconds
            self.longest = max(self.longest, seconds)
        if seconds > 5:
            self.tell(f"  Waiting {math.ceil(seconds)} seconds for Discord.")
        self._sleep(seconds)

    def get(self, path):
        failures = 0
        while True:
            self._wait(self._next - self.clock())
            self.asked += 1
            try:
                status, headers, body = self._request(self._token, path)
            except (OSError, http.client.HTTPException):
                status, headers, body = None, {}, b""
            if status is None or status >= 500:
                failures += 1
                if failures == _TRIES:
                    raise Stop("Discord does not answer.")
                self._next = self.clock() + 2 ** (failures - 1)
                continue
            # As the bridge does it: one line for everything, at most 50 a second.
            delay = 1 / 50
            if headers.get("X-RateLimit-Remaining") == "0":
                delay = max(delay, _seconds(headers.get("X-RateLimit-Reset-After", 1)))
            if status == 429:
                self.refused += 1
                named = headers.get("Retry-After")
                named = json.loads(body)["retry_after"] if named is None else named
                delay = max(delay, _seconds(named))
            self._next = self.clock() + delay
            if status == 429:
                continue
            if status in (403, 404):
                raise Closed
            if status != 200:
                raise Stop(rights.REFUSED.get(status, f"Discord refuses. Status {status}."))
            return json.loads(body)


class Count:
    """Numbers only. What a message says is looked at and dropped."""

    def __init__(self, reader, most):
        self.reader, self.most = reader, most
        self.all, self.kinds, self.lines = Counter(), Counter(), Counter()
        self.began = reader.clock()
        self.whole = False

    def message(self, raw):
        kind = raw.get("type")
        kind = kind if type(kind) is int else -1
        self.all["messages"] += 1
        self.kinds[kind] += 1
        files, reactions = raw.get("attachments") or [], raw.get("reactions") or []
        self.all["with files"] += bool(files)
        self.all["files"] += len(files)
        self.all["bytes"] += sum(file.get("size") or 0 for file in files)
        self.all["with reactions"] += bool(reactions)
        self.all["reactions"] += sum(one.get("count") or 0 for one in reactions)
        if kind == _COPY:
            return
        try:
            odd = ODD in origin(raw).get(9, "")
        except (AttributeError, KeyError, TypeError, ValueError):
            odd = True
        self.lines[kind] += odd

    def walk(self, place):
        """How many messages, and whether these are all. The newest first."""
        found, before = 0, None
        while self.most is None or found < self.most:
            here = f"before={before}&" if before else ""
            page = self.reader.get(f"/channels/{place}/messages?{here}limit=100")
            if not page:
                return found, True
            oldest = min(int(discord_id(raw["id"])) for raw in page)
            if before is not None and oldest >= before:
                raise Stop("Discord gives the same messages again.")
            before = oldest
            for raw in page:
                self.message(raw)
            found += len(page)
            if found >= 10_000 and found % 10_000 < len(page):
                self.reader.tell(f"  {found} messages so far")
        return found, False

    def look(self, place, raw, what):
        """What to say about a channel or a thread, after counting it."""
        self.all[what] += 1
        try:
            found, whole = self.walk(place)
        except Closed:
            self.all[f"{what}, not readable"] += 1
            return "not readable"
        if not found and raw.get("last_message_id"):
            self.all["empty, though Discord names a last message"] += 1
            return "nothing, though Discord names a last message"
        self.all["cut off"] += not whole
        said = None
        if "threads" in what:
            self.all["above 100"] += found > 100
            said = raw.get("message_count")
        if whole and type(said) is int and found < said:
            self.all["threads shorter than Discord says"] += 1
            return f"{found} messages, but Discord says {said}"
        return f"{found} messages" if whole else f"{found} messages or more"

    def threads(self, parent):
        """The archived threads of a channel. The bridge asks for the first two lists only."""
        found, bridge = {}, set()
        for path, by_time, asked in (("threads/archived/public", True, True),
                                     ("users/@me/threads/archived/private", False, True),
                                     ("threads/archived/private", True, False)):
            before = ""
            while True:
                try:
                    page = self.reader.get(f"/channels/{parent}/{path}?{before}limit=100")
                except Closed:
                    self.all["lists of all private threads refused"] += not asked
                    break
                found |= {discord_id(raw["id"]): raw for raw in page["threads"]}
                if asked:
                    bridge |= {discord_id(raw["id"]) for raw in page["threads"]}
                if not page["has_more"] or not page["threads"]:
                    break
                last = page["threads"][-1]
                here = last["thread_metadata"]["archive_timestamp"] if by_time else discord_id(last["id"])
                following = f"before={quote(here)}&"
                if following == before:
                    raise Stop("Discord gives the same threads again.")
                before = following
        self.all["private threads that the bridge does not find"] += len(found.keys() - bridge)
        return found

    def run(self, server):
        tell = self.reader.tell
        try:
            may = rights.bits(self.reader.get("/applications/@me"))
        except Closed:
            raise Stop("Discord says nothing about this bot. Is the token right?") from None
        self.all["may read texts"] = bool(may and any(may.values()))
        channels = self.reader.get(f"/guilds/{server}/channels")
        active = {}
        for raw in self.reader.get(f"/guilds/{server}/threads/active")["threads"]:
            active.setdefault(discord_id(raw["parent_id"]), {})[discord_id(raw["id"])] = raw
        for raw in channels:
            kind, place = raw["type"], discord_id(raw["id"])
            if kind not in _TALK | _FORUM:
                self.all["other kinds of channel"] += kind != _HEADING
                continue
            hidden = _private(raw)
            # Without the ID that stands in for a name elsewhere.
            name = shown_name(raw.get("name"), "") + (", private" if hidden else "")
            if kind in _FORUM:
                self.all["forums"] += 1
                tell(f"{name}: a forum")
            else:
                tell(f"{name}: {self.look(place, raw, 'private channels' if hidden else 'channels')}")
            threads = active.pop(place, {})
            if kind not in _VOICE:
                threads = self.threads(place) | threads
            for number, (thread, about) in enumerate(threads.items(), 1):
                closed = about["type"] == _PRIVATE_THREAD
                what = "private threads" if closed else "threads"
                tell(f"  thread {number}{', private' if closed else ''}: "
                     f"{self.look(thread, about, what)}")
        self.all["threads of channels that Discord did not list"] = sum(map(len, active.values()))
        self.whole = True

    def report(self):
        """Only numbers and fixed words."""
        reader, n = self.reader, self.all
        seconds = max(reader.clock() - self.began, 0.001)
        yield f"counted: {'everything that was asked for' if self.whole else 'NOT finished'}"
        yield f"at most of each channel and thread: {self.most or 'all'}"
        yield f"the bot may read texts: {'yes' if n['may read texts'] else 'no, or not known'}"
        for what in ("channels", "private channels", "threads", "private threads"):
            yield f"{what}: {n[what]}, not readable: {n[f'{what}, not readable']}"
        yield f"forums: {n['forums']}, other kinds of channel: {n['other kinds of channel']}"
        yield f"threads above 100 messages: {n['above 100']}"
        for what in ("threads shorter than Discord says",
                     "private threads that the bridge does not find",
                     "lists of all private threads refused",
                     "threads of channels that Discord did not list",
                     "empty, though Discord names a last message"):
            yield f"{what}: {n[what]}"
        yield f"messages: {n['messages']}, channels and threads that were cut off: {n['cut off']}"
        yield f"by Discord's number of their kind: {_each(self.kinds)}"
        yield f"only a line in Lalia, by kind: {_each(self.lines)}"
        yield f"messages with reactions: {n['with reactions']}, reactions: {n['reactions']}"
        yield f"messages with files: {n['with files']}, files: {n['files']}, MB: {n['bytes'] // 10**6}"
        yield (f"seconds: {seconds:.0f}, questions: {reader.asked}, "
               f"messages a second: {n['messages'] / seconds:.0f}")
        yield (f"waits: {reader.waits}, seconds waited: {reader.waited:.0f}, "
               f"longest: {reader.longest:.1f}, refused as too fast: {reader.refused}")


def _each(counter):
    return ", ".join(f"{kind}: {many}" for kind, many in sorted(counter.items()) if many) or "none"


def main(words, *, server=input, token=getpass.getpass, request=rights.request,
         sleep=time.sleep, clock=time.monotonic):
    """True if all was counted. No text of an error is printed: it could hold anything."""
    if words not in ([], ["all"]):
        print("Give no word, or the word: all")
        return False

    def tell(line):
        print(line, flush=True)

    count = None
    try:
        guild = discord_id(server("Discord server ID: ").strip())
        reader = Reader(token("Bot token (not shown): ").strip(), tell, request, sleep, clock)
        count = Count(reader, None if words else FEW)
        tell("Counting. Ctrl+C stops it and prints what is there so far.\n")
        count.run(guild)
    except KeyboardInterrupt:
        tell("\nStopped.")
    except Closed:
        tell("Discord does not show this server to the bot, or its ID is wrong.")
    except Stop as why:
        tell(str(why))
    except Exception as error:  # Whatever it is, its text stays here.
        tell(f"Stopped by a fault: {type(error).__name__}")
    if count is None:
        return False
    tell("\n--- only numbers: nothing here is private ---")
    for line in count.report():
        tell(line)
    tell("--- end ---")
    return count.whole


if __name__ == "__main__":
    sys.exit(0 if main(sys.argv[1:]) else 1)
