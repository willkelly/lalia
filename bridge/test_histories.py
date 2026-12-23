"""Generated histories against in-memory models, with no network or live data."""

from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

import hegel
from hegel import generators as gs

if __package__:
    from .channels import ChannelTitles
    from .spool import Spool
    from .test_spool import message
else:
    from channels import ChannelTitles
    from spool import Spool
    from test_spool import message


CHANNELS = ("2", "3", "4")
NAMES = ("lobby", "hall", "café")


class Histories(unittest.TestCase):
    @hegel.test(test_cases=40, database=False)
    def test_backfill_with_interleaved_deletions_and_restarts(self, tc):
        with TemporaryDirectory() as tmp:
            directory = Path(tmp) / "spool"
            spool = Spool(directory, "1")
            remaining = list(range(17, 0, -1))
            seen, deleted = set(), set()
            try:
                while remaining:
                    through = spool.watermark()
                    n = tc.draw(gs.integers(1, 6))
                    batch, remaining = remaining[:n], remaining[n:]
                    if tc.draw(gs.booleans()):
                        gone = tc.draw(gs.integers(1, 17))
                        deleted.add(gone)
                        spool.delete("2", [str(gone)])
                    before = str(min(seen)) if seen else None
                    spool.older("2", before, [message(str(i)) for i in batch], through)
                    seen.update(batch)
                    if tc.draw(gs.booleans()):
                        spool.close()
                        spool = Spool(directory, "1")
                    self.assertEqual(spool.before("2"), str(min(seen)))
                    self.assertEqual(spool.cursor("2"), "17")
                    self.assertEqual([int(mid) for mid, _ in spool.known_page("2", 1, 17, 17)],
                                     sorted(seen - deleted, reverse=True))
                spool.older("2", "1", [], spool.watermark())
                self.assertEqual(spool.before("2"), "0")
            finally:
                spool.close()

    @hegel.test(test_cases=150, database=False)
    def test_gateway_gets(self, tc):
        titles = ChannelTitles()
        # A hint gets one veto over a conflicting REST reply. A newer
        # signal during the read takes precedence even over confirmation.
        published, hints, queue = {}, {}, {}
        known, started, vetoed = {}, set(), set()
        generation = 0
        reading = None

        def check():
            self.assertEqual(titles.changed.is_set(), bool(queue))
            self.assertEqual(titles.next_channel(), next(iter(queue), None))

        def begin(channel):
            nonlocal reading
            titles.begin(channel)
            reading = (channel, generation)
            known[channel] = None
            started.add(channel)
            queue.pop(channel, None)

        def answer(channel, name):
            nonlocal reading
            accepted = titles.finish(channel, name)
            if not reading or reading[0] != channel:
                self.assertFalse(accepted)
                return
            _, issued = reading
            reading = None
            if issued != generation or queue.get(channel, name) != name:
                self.assertFalse(accepted)
            elif hints.get(channel, name) != name and channel not in vetoed:
                self.assertFalse(accepted)
                vetoed.add(channel)
                queue[channel] = None
            else:
                self.assertEqual(accepted, published.get(channel) != name)
                published[channel] = name
                hints.pop(channel, None)
                vetoed.discard(channel)
                queue.pop(channel, None)

        begin("2")
        for _ in range(48):
            action = tc.draw(gs.sampled_from((
                "get", "get", "hint", "hint", "refresh", "resume", "ready",
                "abort", "reply", "reply", "wrong reply", "wrong abort")))
            channel = tc.draw(gs.sampled_from(CHANNELS))
            if action == "ready":
                generation += 1
                titles.reset()
                published.clear()
                hints.clear()
                known.clear()
                started.clear()
                vetoed.clear()
                queue.clear()
            elif action == "resume":
                titles.resume()
                published.clear()
                for key in known:
                    if key in started:
                        queue[key] = None
            elif action in ("refresh", "hint"):
                name = tc.draw(gs.sampled_from(NAMES)) if action == "hint" else None
                titles.refresh(channel, name)
                known[channel] = None
                if name is not None:
                    baseline = published.get(channel) if reading != (channel, generation) else None
                    if hints.get(channel, baseline) == name:
                        check()
                        continue
                    hints[channel] = name
                    vetoed.discard(channel)
                if channel in started:
                    queue[channel] = name
            elif action == "get":
                if reading:
                    with self.assertRaises(RuntimeError):
                        titles.begin(channel)
                else:
                    begin(channel)
            else:
                if reading:
                    channel = reading[0]
                    if action.startswith("wrong"):
                        channel = "3" if channel == "2" else "2"
                if action.endswith("abort"):
                    titles.abort(channel)
                    if reading and reading[0] == channel:
                        if reading[1] == generation:
                            queue[channel] = None
                        reading = None
                else:
                    answer(channel, tc.draw(gs.sampled_from(NAMES)))
            check()

        # Once hints cease, every channel converges after at most two
        # fresh reads, even after an interrupted or superseded GET.
        if reading:
            answer(reading[0], "hall")
        for channel in CHANNELS:
            begin(channel)
            answer(channel, "lobby")
            if channel in queue:
                begin(channel)
                answer(channel, "lobby")
        check()
        self.assertFalse(queue)
        self.assertEqual(published, dict.fromkeys(CHANNELS, "lobby"))

    @hegel.test(test_cases=80, database=False)
    def test_durable_outbox(self, tc):
        with TemporaryDirectory() as tmp:
            self.outbox(tc, Path(tmp) / "spool")

    def outbox(self, tc, directory):
        scope = CHANNELS
        spool = Spool(directory, "1", title_channels=scope)
        # Track each observation by the turn that produced it, independent
        # of SQLite's sequence numbers. Keep old pages for delayed replies.
        titles, fences, messages, receipts = {}, {}, {}, []
        queued, rejected = set(), set()
        prefer_title = False

        def page():
            actual = spool.pending()
            eligible = [c for c in scope if c in titles and titles[c][0] in queued]
            if eligible and (prefer_title or not messages):
                channel = min(eligible, key=titles.get)
                token, time, name = titles[channel]
                self.assertEqual(actual, [{"guild_id": "1", "channel_id": channel,
                                           "observed_ms": time, "channel_name": name}])
                return actual, [token], True
            if messages:
                channel = next(iter(messages.values()))
                tokens = [t for t, c in messages.items() if c == channel]
                self.assertEqual([(r["channel_id"], r["message_id"]) for r in actual],
                                 [(channel, str(t)) for t in tokens])
                return actual, tokens, False
            self.assertEqual(actual, [])

        try:
            for turn in range(1, 41):
                action = tc.draw(gs.sampled_from((
                    "observe", "observe", "fresh", "message", "restart",
                    "ack", "reject", "replay", "observe")))
                channel = tc.draw(gs.sampled_from(scope))
                if action in ("observe", "fresh"):
                    name = tc.draw(gs.sampled_from(NAMES))
                    time = tc.draw(gs.integers(1, 9))
                    fresh = action == "fresh"
                    expected = True
                    stamp = time
                    if channel in titles:
                        old, previous, old_name = titles[channel]
                        if old in rejected:
                            expected = (time, name) != (previous, old_name)
                        elif fresh:
                            stamp = max(time, fences[channel] + 1)
                        else:
                            expected = name != old_name and (time, name) > (fences[channel], old_name)
                            if name == old_name:
                                fences[channel] = max(time, fences[channel])
                    self.assertEqual(spool.observe_title(channel, name, time, fresh=fresh), expected)
                    if expected:
                        titles[channel] = (turn, stamp, name)
                        fences[channel] = stamp
                        queued.add(turn)
                elif action == "message":
                    spool.ingest(channel, message(str(turn), channel_id=channel))
                    messages[turn] = channel
                elif action == "restart":
                    spool.close()
                    scope = tc.draw(gs.sampled_from((CHANNELS, (channel,))))
                    spool = Spool(directory, "1", title_channels=scope)
                    prefer_title = False
                elif receipts:
                    rows, tokens, title = (tc.draw(gs.sampled_from(receipts))
                                           if action == "replay" else receipts[-1])
                    if title and action == "reject":
                        token, = tokens
                        current = titles[rows[0]["channel_id"]][0]
                        live = current == token and token in queued
                        with (self.assertLogs if live else self.assertNoLogs)(level="WARNING"):
                            self.assertTrue(spool.refuse_future_title(rows))
                        if live:
                            rejected.add(token)
                    else:
                        spool.ack(rows)
                    prefer_title = not title
                    queued.difference_update(tokens)
                    for token in tokens:
                        messages.pop(token, None)
                if pending := page():
                    receipts.append(pending)
            spool.close()
            scope = CHANNELS
            prefer_title = False
            spool = Spool(directory, "1", title_channels=scope)
            while pending := page():
                rows, tokens, title = pending
                spool.ack(rows)
                prefer_title = not title
                queued.difference_update(tokens)
                for token in tokens:
                    messages.pop(token, None)
        finally:
            spool.close()
