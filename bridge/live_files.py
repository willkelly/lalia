"""Give saved files and fill the gaps from Discord while messages keep coming."""

import asyncio
from collections import Counter
import heapq
import re

if __package__:
    from . import attachments as cdn
    from .files import Away, CHANGED, NOT_SAVED, Copy, _Progress, _current, _give_to, apart
else:
    import attachments as cdn
    from files import Away, CHANGED, NOT_SAVED, Copy, _Progress, _current, _give_to, apart


OTHER = "it has another size, and is no whole picture"
FRESH_BAD = "the fresh copy has another size and is no whole picture"
REOPEN = {CHANGED, NOT_SAVED, OTHER}
DISK = ("The files disk is unavailable or full. Files will resume when it is writable. "
        "New messages come meanwhile.")


def totals(places):
    given = waiting = 0
    ends = Counter()
    for why, missing, count in places.file_counts():
        if missing or why in REOPEN:
            waiting += count
        elif why is None:
            given += count
        else:
            ends[why] += count
    return (f"Files: {given:,} in Lalia, {waiting:,} still to do, {sum(ends.values()):,} cannot come"
            + "".join(f"; {count:,}: {why}" for why, count in sorted(ends.items())) + ".")


class LiveFiles:
    """The owner's loop owns the spool, two queues and one index of the lists.
    One worker for old messages, another always free for live attachments."""

    def __init__(self, places, saved, spool, *, connection=None):
        self.places, self.saved, self.spool = places, saved, spool
        self.connection = () if connection is None else (connection,)
        self.links = {}
        self.queue = [[], []]
        self.queued, self.busy, self.later, self.failures = {}, {}, {}, {}
        self.wake = asyncio.Event()
        self.ready = asyncio.Event()
        self.giving, self.publishing = asyncio.Lock(), asyncio.Lock()
        self.delay, self.refused = 1, None
        self.index = None
        self.unfinished = set()
        places.downloads = self

    def connected(self, lookup):
        self.lookup = lookup
        self.ready.set()

    def remember(self, channel, message, attachments):
        key = channel, message
        removed = self.queued.pop(key, None)
        self.failures.pop(key, None)
        if timer := self.later.pop(key, None):
            timer.cancel()
        if removed is not None and not self.queued:
            self.heard()
        if attachments:
            self.links[key] = {item["id"]: item for item in attachments}
        else:
            self.links.pop(key, None)

    def changed(self, channel, message, live, attachments=()):
        key = channel, message
        if attachments and key not in self.links:
            # Even a page with no live link has the size in key 8.
            self.links[key] = {item["id"]: item for item in attachments}
        if timer := self.later.pop(key, None):
            timer.cancel()
        if live or key not in self.queued:
            self.queued[key] = live
            if key not in self.busy:
                heapq.heappush(self.queue[live], (-int(message), key))
        self.wake.set()

    def heard(self):
        if self.refused is not None:
            self.refused.cancel()
            self.refused = None
            self.wake.set()

    def _away(self, error):
        if self.refused is None and self.queued:
            if self.delay == 1:
                self.places.tell(str(error) if isinstance(error, Away) and str(error) else DISK)
            self.refused = asyncio.get_running_loop().call_later(self.delay, self.heard)
            self.delay = min(900, 2 * self.delay)

    def _wanted(self, file):
        note = self.notes.get(file)
        return note is None or note[1] in REOPEN or file in self.retry_access

    async def run(self, driver, noted):
        self.driver, self.noted = driver, noted
        self.notes = self.places.file_notes()
        # Access may have changed since the last start. Keep the refusal in
        # the closing count until we have another answer.
        self.retry_access = {file for file, (_, why) in self.notes.items() if why == cdn.REFUSED}
        for path in self.spool.glob("attachments-*.jsonl"):
            if match := re.fullmatch(r"attachments-([0-9]+)-([0-9]+)\.jsonl", path.name):
                self.unfinished.add(match.groups())
                self.changed(*match.groups(), False)
        for key in self.places.with_files():
            self.changed(*key, False)
        first = True
        self.wake.set()
        try:
            await self.ready.wait()
            async with asyncio.TaskGroup() as group:
                while True:
                    await self.wake.wait()
                    self.wake.clear()
                    if not self.queued:
                        self.heard()
                        if not self.busy and not self.later:
                            if first:
                                self.places.tell(totals(self.places))
                                first = False
                            # The first totals can precede a listed file's message.
                            if (self.places.waiting and self.index is not None
                                    and self.progress.count and not self.progress.left):
                                self.places.files_done()
                        continue
                    if self.refused is not None:
                        continue
                    if self.index is None:
                        if self.busy:
                            continue
                        try:
                            listed = await apart(self.saved.read)
                        except Away as error:
                            # A newer list could reopen a refusal. If no file is
                            # wanted yet, a missing disk needs no retry timer.
                            if not any(self._wanted(file)
                                       for key in self.queued for file in self.places.attachments(*key)):
                                self.queued.clear()
                                self.wake.set()
                                continue
                            self._away(error)
                            continue
                        self.index = dict(listed)
                        self.progress = _Progress(listed, self.places.progress)
                        self.progress.saved(self.notes)
                    for live in (True, False):
                        queue = self.queue[live]
                        while queue and live not in self.busy.values():
                            _, key = heapq.heappop(queue)
                            if self.queued.get(key) != live or key in self.busy:
                                continue
                            del self.queued[key]
                            self.busy[key] = live
                            group.create_task(self._work(key, live, self.index))
        finally:
            self.places.downloads = None
            self.heard()
            for timer in self.later.values():
                timer.cancel()
            self.places.tell(totals(self.places))

    async def _work(self, key, live, index):
        try:
            await self._message(key, index)
        except (Away, OSError) as error:
            # Even the last link may have succeeded before NFS reported an error.
            self.index = None
            if self.places.file_home(*key) and self.places.attachments(*key):
                self.changed(*key, live)
                self._away(error)
        except cdn.Later as error:
            if key not in self.queued and self.places.file_home(*key):
                delay = self.failures.get(key, 1)
                self.failures[key] = min(delay * 2, 120)
                self.later[key] = asyncio.get_running_loop().call_later(
                    max(delay, error.seconds), self.changed, *key, live)
        else:
            self.failures.pop(key, None)
            self.delay = 1
        finally:
            del self.busy[key]
            if key in self.queued:
                heapq.heappush(self.queue[self.queued[key]], (-int(key[1]), key))
            self.wake.set()

    async def _judge(self, key, saved):
        home = self.places.file_home(*key)
        if not home or not saved:
            return
        channel, message = key
        judged = await _give_to(message, home, saved, self.driver, self.saved, self.giving)
        if not judged:
            return
        for file, (stamp, why) in judged.items():
            # The old refusal predates downloading. A fresh copy gets exactly
            # the same Rust check, including on replay after a lost mark.
            if why == OTHER and cdn.original(saved[file][0], channel, message, file):
                judged[file] = stamp, FRESH_BAD
        await self.noted()
        self._note(judged)

    def _note(self, judged):
        self.places.filed(judged)
        self.notes.update(judged)
        self.retry_access.difference_update(judged)
        self.progress.saved(judged)

    async def _message(self, key, index):
        channel, message = key
        links = self.links.pop(key, {})
        if not self.places.file_home(*key):
            if key in self.unfinished:
                await self._discard(key, cdn.Batch(self.spool, self.saved.folder, self.saved.marker, *key))
            return
        source, saved = index.get(message, (channel, {}))
        if channel != source:
            return
        ids = self.places.attachments(*key)
        # Try every previously unseen grab before asking Discord. Successful
        # notes are final, including those written by the old bridge.
        await self._judge(key, {file: saved[file] for file in ids if file in saved
                                and not _current(self.notes.get(file), saved[file][0].stamp)})
        # No driver answer for a listed file means its row isn't available
        # yet. A missing note alone is enough only for an unlisted file.
        wanted = [file for file in ids if self._wanted(file)
                  and (file not in saved or file in self.notes)]
        if not wanted and key not in self.unfinished:
            return
        batch = cdn.Batch(self.spool, self.saved.folder, self.saved.marker, *key)
        await apart(batch.resume, wanted)
        self.unfinished.add(key)
        fresh = None
        for file in wanted:
            if not self.places.file_home(*key) or file not in self.places.attachments(*key):
                await self._discard(key, batch)
                return
            if file in batch.lines:
                continue
            try:
                if file in links and links[file]["size"] > cdn.LIMIT:
                    raise cdn.Unavailable(cdn.LARGE)
                if fresh is None and file in links and links[file].get("url"):
                    try:
                        await apart(batch.take, links[file], *self.connection)
                        continue
                    except cdn.Unavailable as error:
                        if str(error) == cdn.LARGE:
                            raise
                if fresh is None:
                    try:
                        fresh = await self.lookup(*key)
                    except cdn.Unavailable as error:
                        fresh = error
                if isinstance(fresh, cdn.Unavailable):
                    raise fresh
                if file not in fresh:
                    raise cdn.Unavailable(cdn.GONE)
                item = fresh[file]
                if (type(item.get("size")) is not int or item["size"] < 0
                        or not isinstance(item.get("filename"), str)):
                    raise cdn.Later
                try:
                    item["filename"].encode()
                except UnicodeError:
                    raise cdn.Later from None
                await apart(batch.take, item, *self.connection)
            except cdn.Unavailable as error:
                stamp = saved[file][0].stamp if file in saved else ""
                self._note({file: (stamp, str(error))})
        if batch.lines:
            async with self.publishing:
                if (not self.places.file_home(*key)
                        or not batch.lines.keys() <= set(self.places.attachments(*key))):
                    await self._discard(key, batch)
                    return
                stamp = await apart(batch.publish, self.saved.latest)
                self.saved.latest = stamp
                new = {file: [Copy(stamp, line["path"], line["bytes"], line["sha256"])]
                       for file, line in batch.lines.items()}
                saved.update(new)
                index[message] = channel, saved
                batch.lines.clear()
                await apart(batch.record)
            await self._judge(key, new)
        self.unfinished.discard(key)

    async def _discard(self, key, batch):
        # A replacement will pick up parts for IDs that survived the edit.
        if not self.places.attachments(*key):
            await apart(batch.resume, set())
            self.unfinished.discard(key)
