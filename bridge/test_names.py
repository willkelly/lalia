"""Channels and their names on both sides, with a made-up service.

doc/design/bridge-service.md, "The program (part B)" and "Two names", has the rules.
"""

import asyncio
from contextlib import suppress
import os
from pathlib import Path
import shutil
from tempfile import TemporaryDirectory
import unittest

import hegel
from hegel import generators as gs

if __package__:
    from . import gateway, mirror
    from .places import Places
    from .test_mirror import Broken, CHANNEL, Discord, patiently
else:
    import gateway
    import mirror
    from places import Places
    from test_mirror import Broken, CHANNEL, Discord, patiently


class Lalia:
    """The service, and the bridge's program, which knows the names of its newest roster."""

    name_room = 128

    def __init__(self):
        self.names, self.known = {}, {}
        self.taken = set()  # IDs of channels that people made.
        self.room = 80
        self.how = None  # What happens to the next questions.
        self.asked, self.put, self.written = [], [], []
        self.renewed = lambda: None

    def roster(self):
        """Another device brings the newest one."""
        if self.known != self.names:
            self.known = {**self.names}
            self.renewed()

    async def ask(self, text, *why):
        first, *lines = text.split("\n")
        what, channel, *_ = first.split(" ")
        if what == "called":
            return [f"name {self.known[channel].encode().hex()}"] if channel in self.known else []
        if what == "mark":
            return []
        if what != "channels":
            self.put.append((what, channel))
            self.written += [line.split(" ")[1:3] for line in lines or [first]]
            return []
        assert int(channel) == len(lines) > 0
        self.asked.append([line.split(" ")[0] for line in lines])
        if self.how == "crash before":
            raise Broken
        if self.how not in (None, "crash after", "lost"):
            return [f"later {self.how}"]
        answer = []
        for line in lines:
            channel, wish, now = line.split(" ")
            wish, now = (None if part == "-" else bytes.fromhex(part).decode() for part in (wish, now))
            has = self.names.get(channel)
            if channel in self.taken:
                answer.append(f"taken {channel}")
            elif has is None and len(self.names) >= self.room:
                answer.append(f"full {channel}")
            elif has in (None, now, wish):
                self.names[channel] = wish
            else:
                answer.append(f"name {channel} {has.encode().hex()}")
        if self.how == "crash after":
            raise Broken
        if self.how == "lost":
            return ["later unreachable"]
        self.known = {**self.names}
        return answer

    async def ended(self):
        await asyncio.Event().wait()


class Names(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory(dir=os.environ.get("TMPDIR"))
        self.addCleanup(folder.cleanup)
        self.home = Path(folder.name)
        self.discord, self.lalia, self.said = Discord(), Lalia(), []
        self.places = None
        self.start()

    def start(self, lost=False):
        """The bridge starts, perhaps without what it had saved."""
        if self.places:
            self.places.close()
        if lost:
            shutil.rmtree(self.home / "spool")
        self.said.clear()
        self.places = Places(self.home / "spool", "1", tell=self.said.append)
        self.addCleanup(self.places.close)
        self.places.begin(self.discord.answered())
        self.lalia.renewed = lambda: self.places.heard(roster=True)
        self.list()

    def list(self, *, read=True):
        tops = [place for place in self.discord.places.values() if place["parent_id"] is None]
        self.places.listed([self.discord.known(place) for place in tops], [])
        for place in tops if read else ():
            self.places.allowed(place["id"], self.discord.answered())
        self.places.heard()

    def have(self, how=None):
        """What the bridge does when something has woken it. Returns what it asked for."""
        self.lalia.how = how
        self.lalia.asked.clear()
        with suppress(Broken):
            asyncio.run(mirror.have(self.places, self.lalia))
        return [*self.lalia.asked]

    def post(self, place, text="one"):
        self.discord.sent += 1000
        mid = self.discord.new_id()
        self.discord.where[mid] = place
        self.places.ingest(place, self.discord.raw(mid, "plain", text))
        return mid

    def deliver(self):
        """Until the bridge has nothing to do."""
        async def run():
            idle = asyncio.Event()

            class Changed(asyncio.Event):
                async def wait(self):
                    if not self.is_set():
                        idle.set()
                    await super().wait()

            task = asyncio.create_task(mirror.deliver(self.places, Changed(), self.lalia))
            async with patiently(self):
                await idle.wait()
            task.cancel()

        self.lalia.asked.clear()
        self.lalia.put.clear()
        asyncio.run(run())

    @hegel.test(test_cases=400, database=False)
    def history(self, tc):
        """The newest name wins, as far as anybody can know which one that is."""
        self.setUp()
        title, names = self.discord.places[CHANNEL], (f"name {number}" for number in range(100))
        noted, lost, since = None, False, []  # What happened since the last answer.

        def allowed(has):
            of = {part: [at for at, (what, _) in enumerate(since) if what == part]
                  for part in ("person", "try")}
            now = title["name"]
            tried = [at for at in of["try"] if since[at][1] == now]
            if lost:
                return {has, now} if of["try"] else {has}
            if now == noted and not of["try"]:
                return {has}
            if not of["person"]:
                return {now}
            if now == noted:
                return {now, has}
            if not tried:
                return {now}
            # What a person called it after the bridge had asked is newer. If it was before,
            # the bridge may have heard of it only now.
            return {has} if of["person"][-1] > tried[0] else {has, now}

        for _ in range(tc.draw(gs.integers(3, 14))):
            has = self.lalia.names.get(CHANNEL)
            act = tc.draw(gs.sampled_from((
                "discord", "discord", "back", "person", "person", "roster", "start", "lost spool",
                "ask", "ask", "ask", "lost", "crash before", "crash after", "unreachable", "wrong")))
            if act == "discord" or act == "back" and noted not in (None, title["name"]):
                title["name"] = next(names) if act == "discord" else noted
                since.append(("discord", title["name"]))
                self.list()
            elif act == "person" and has:
                self.lalia.names[CHANNEL] = next(names)
                since.append(("person", None))
            elif act == "roster":
                self.lalia.roster()
            elif act == "start":
                self.start()
            elif act == "lost spool":
                self.start(lost=True)
                noted, lost, since = None, has is not None, []
            elif act in ("ask", "lost", "crash before", "crash after", "unreachable", "wrong"):
                right = allowed(has)
                asked = self.have(None if act == "ask" else act)
                now = self.lalia.names.get(CHANNEL)
                if act == "ask" or not asked:
                    self.assertIn(now, right, since)
                    self.assertEqual(self.have(), [], "asked again without a reason")
                    noted, lost, since = title["name"], False, []
                    if self.lalia.known.get(CHANNEL) != now:  # The bridge has yet to hear of it.
                        since.append(("person", None))
                else:
                    self.assertIn(now, {has, title["name"]})
                    since.append(("try", title["name"]))
                    if act.startswith("crash"):
                        self.start()
                    else:
                        self.assertEqual(self.have(), [], "asked by a clock")
                        self.places.heard()

    def test_the_newest_name_wins_in_any_order(self):
        self.history()

    def test_a_name_from_lalia_stays_at_every_start(self):
        self.have()
        self.lalia.names[CHANNEL] = "fun"
        for lost in (False, True, False):
            self.start(lost)
            self.lalia.roster()
            self.assertEqual(self.have(), [])
            self.assertEqual(self.lalia.names[CHANNEL], "fun")
        self.discord.places[CHANNEL]["name"] = "new"
        self.list()
        self.assertEqual(self.have(), [[CHANNEL]])
        self.assertEqual(self.lalia.names[CHANNEL], "new")

    def test_a_new_name_that_discord_takes_back_goes_from_lalia_too(self):
        self.have()
        for heard in (False, True):
            for person in (None, "fun"):
                with self.subTest(heard=heard, person=person):
                    for name, how in (("new", "lost"), ("general", None)):
                        self.discord.places[CHANNEL]["name"] = name
                        self.list()
                        if how is None and person:
                            self.lalia.names[CHANNEL] = person
                        if how is None and heard:
                            self.lalia.roster()
                        self.have(how)
                    # Only if the bridge has heard of it, it can tell that somebody gave it later.
                    self.assertEqual(self.lalia.names[CHANNEL], person if person and heard else "general")
                    self.lalia.names[CHANNEL] = "general"
                    self.lalia.roster()

    def test_a_break_before_the_question_does_not_count_as_one(self):
        self.discord.open("9", 0, "small")
        self.list()
        self.have()
        self.discord.places[CHANNEL]["name"], self.discord.places["9"]["name"] = "new", "newer"
        self.list()
        ask = self.lalia.ask

        async def breaks(text, *why):
            if text == "called 9":
                raise Broken
            return await ask(text)

        self.lalia.ask = breaks
        self.assertEqual(self.have(), [])
        self.lalia.ask = ask
        self.start()
        self.lalia.names[CHANNEL] = "fun"  # The bridge has not heard of it.
        self.have()
        self.assertEqual(self.lalia.names, {CHANNEL: "new", "9": "newer"})

    def test_all_channels_are_one_question(self):
        for number in range(3, 43):
            self.discord.open(str(number), 0, "same name")
        self.list()
        self.assertEqual([len(asked) for asked in self.have()], [41])
        self.assertEqual(len(self.lalia.names), 41)
        # They swap their names with others, and one is new with an old name.
        for place, name in {CHANNEL: "a", "3": "general"}.items():
            self.discord.places[place]["name"] = name
        self.discord.open("50", 0, "general")
        self.list()
        self.lalia.names["3"] = "fun"  # The bridge does not know this yet.
        self.assertEqual(self.have(), [[CHANNEL, "3", "50"], ["3"]])
        self.assertEqual({p: self.lalia.names[p] for p in (CHANNEL, "3", "4", "50")},
                         {CHANNEL: "a", "3": "general", "4": "same name", "50": "general"})

    def test_a_long_name_is_cut_and_that_is_no_rename(self):
        self.discord.places[CHANNEL]["name"] = "é" * 100
        self.list()
        for how in ("lost", None, None):
            self.have(how)
            self.start()
            self.lalia.roster()
            self.assertEqual(self.lalia.names[CHANNEL], "é" * 62 + "…")
        self.lalia.names[CHANNEL] = "short"
        self.lalia.roster()
        self.assertEqual(self.have(), [])

    def test_only_the_channels_that_lalia_lacks_wait(self):
        self.have()
        self.discord.open("9", 0, "small")
        self.discord.open("8", 0, "theirs")
        self.lalia.room, self.lalia.taken = 1, {"8"}
        self.list()
        for place in (CHANNEL, "9", "8"):
            self.post(place)
        self.deliver()
        self.assertEqual(self.lalia.put, [("put", CHANNEL)])
        self.assertEqual(self.lalia.asked, [["8", "9"]])
        self.assertEqual(sorted(line.split(".")[0] for line in self.said), [
            "small: Lalia has no room for more channels",
            "theirs: This Discord channel can't be mirrored: a channel with its ID exists already"])
        # Something from Discord is no reason to ask for room, a newer roster is.
        self.places.heard()
        self.deliver()
        self.assertEqual(self.lalia.asked, [])
        self.places.heard(roster=True)
        self.deliver()
        self.assertEqual((self.lalia.asked, len(self.said)), ([["9"]], 2))
        self.lalia.room = 2
        self.places.heard(roster=True)
        self.deliver()
        self.assertEqual((self.lalia.asked, self.lalia.put), ([["9"]], [("put", "9")]))
        self.start()
        self.deliver()
        self.assertEqual((self.lalia.asked, len(self.said)), ([["8"]], 1))
        self.lalia.taken.clear()
        self.lalia.room = 3
        self.start()
        self.deliver()
        self.assertEqual(self.lalia.put, [("put", "8")])

    def test_a_refusal_with_an_unknown_word_is_said_and_ends_nothing(self):
        ask = self.lalia.ask

        async def strange(text, *why):
            return [f"strange {CHANNEL}"] if text.startswith("channels") else await ask(text)

        self.lalia.ask = strange
        self.post(CHANNEL)
        self.deliver()
        self.places.heard(roster=True)
        self.deliver()
        self.assertEqual((self.lalia.put, len(self.said)), ([], 1))
        self.assertIn("new name: strange.", self.said[0])

    def test_a_name_that_lalia_never_takes_holds_up_only_its_channel(self):
        ask, title = self.lalia.ask, self.discord.places[CHANNEL]

        async def strict(text, *why):
            first, *lines = text.split("\n")
            good = [line for line in lines if b"odd".hex() not in line.split(" ")[1]]
            answer = [f"odd {line.split(' ')[0]}" for line in lines if line not in good]
            return answer + (await ask("\n".join([f"channels {len(good)}", *good])) if good or not lines
                             else []) if lines else await ask(text)

        self.lalia.ask = strict
        title["name"] = "odd"
        self.discord.open("9", 0, "small")
        self.list()
        for place in (CHANNEL, "9"):
            self.post(place)
        for _ in range(2):
            self.places.heard(roster=True)
            self.deliver()
        self.assertEqual((self.lalia.names, len(self.said)), ({"9": "small"}, 1))
        self.assertIn("odd: Lalia takes no such name", self.said[0])
        title["name"] = "good"
        self.list()
        self.deliver()
        self.assertEqual(self.lalia.put, [("put", CHANNEL)])
        title["name"] = "odd again"
        self.list()
        self.post(CHANNEL)
        self.deliver()  # It keeps the good one, and its messages go on.
        self.assertEqual((self.lalia.names[CHANNEL], self.lalia.put), ("good", [("put", CHANNEL)]))
        self.assertEqual(len(self.said), 2)

    def test_a_new_name_without_room_leaves_the_old_one(self):
        self.have()
        self.discord.places[CHANNEL]["name"] = "longer"
        self.list()
        ask = self.lalia.ask

        async def full(text, *why):
            return [f"full {CHANNEL}"] if text.startswith("channels") else await ask(text)

        self.lalia.ask = full
        self.post(CHANNEL)
        self.deliver()
        self.assertEqual(self.lalia.put, [("put", CHANNEL)])
        self.assertEqual(self.said, [
            "longer: Lalia has no room for this new name. The channel keeps the old one."])

    def test_what_the_service_refuses_waits_and_is_said_once(self):
        self.have()
        self.discord.open("9", 0, "small")
        for word, sentence, again in (
                ("unreachable", "auth.wilk.dev does not answer now.", True),
                ("outdated", "The service must be deployed anew: it is older than its own list.", True),
                ("wrong", "The service at auth.wilk.dev is older than this program.", True),
                ("device_unknown", "The service at auth.wilk.dev does not know this bridge.", True),
                ("something_new", "The service at auth.wilk.dev says something_new.", True),
                ("not_allowed", "The service does not take channels from this bridge.", False)):
            with self.subTest(word):
                self.start()
                self.lalia.how = word
                self.post(CHANNEL)
                self.post("9")
                self.deliver()
                self.assertEqual((self.lalia.asked, self.lalia.put), ([["9"]], [("put", CHANNEL)]))
                for _ in range(2):
                    self.post(CHANNEL)
                    self.deliver()
                    # A message alone wakes the bridge, but is no contact here yet.
                    self.assertEqual((self.lalia.asked, self.lalia.put), ([], [("put", CHANNEL)]))
                    self.places.heard()
                    self.deliver()
                    self.assertEqual(self.lalia.asked, [["9"]] * again)
                self.assertEqual(len(self.said), 1)
                self.assertTrue(self.said[0].startswith(sentence), self.said)
        self.lalia.how = None
        self.start()
        self.deliver()
        self.assertEqual(self.lalia.put, [("put", "9")] * 6)

    def test_what_is_heard_during_a_question_is_a_reason_for_the_next(self):
        ask, moments = self.lalia.ask, []

        async def slow(text, *why):
            answer = await ask(text)
            if text.startswith("channels") and not moments:
                moments.append(text)
                self.places.heard()  # The network is back, too late for this question.
                self.lalia.how = None
            return answer

        self.lalia.ask, self.lalia.how = slow, "unreachable"
        self.deliver()  # No message waits, so nothing else wakes the bridge.
        self.assertEqual(len(self.lalia.asked), 2)
        self.assertEqual(self.lalia.names, {CHANNEL: "general"})

    def test_the_old_messages_come_when_the_service_takes_the_channel_later(self):
        discord, lalia, said = self.discord, self.lalia, self.said
        discord.history = True
        self.have()
        for place, about in {"9": "small", "8": "third"}.items():
            discord.open(place, 0, about)
        thread = discord.new_id()
        discord.open(thread, 11, "a thread", "9")
        for place in (CHANNEL, "9", "8", thread):
            for _ in range(300):  # More than one page.
                discord.post("plain", "one", None, place)
        discord.sent += 5000
        old = {(discord.home(place), mid) for mid, place in discord.where.items()}
        self.start()
        self.places.start_history()
        lalia.how, lalia.room = "unreachable", 2

        def written():
            return {tuple(target) for target in lalia.written}

        async def until(true):
            while not true():
                await asyncio.sleep(0.001)

        def news():
            with discord.world:
                discord.sent += 1000
                return CHANNEL, discord.post("plain", "now", None)

        async def owner():
            await until(lambda: len(written()) == 300 and self.places._left == {"9", "8", thread})
            for _ in range(100):  # Nothing comes from Discord, so nothing is asked.
                await asyncio.sleep(0.001)
            count = len(lalia.asked)
            self.assertFalse([line for line in said if line.startswith("All old")])
            # The service is back, but nobody has said so. The next message on Discord does.
            lalia.how = None
            first = news()
            await until(lambda: [line for line in said if line.startswith("All old")])
            self.assertGreater(len(lalia.asked), count)
            self.assertIn("did not take, with their messages: 1.", said[-1])
            here = {place for place, _ in written()}
            self.assertEqual(len(here), 2)
            self.assertEqual(written(), {one for one in old if one[0] in here} | {first})
            # Then there is room again.
            lalia.room = 3
            lalia.renewed()  # As mirror() has set it.
            await until(lambda: written() == old | {first})
            raise Broken

        async def check():
            rest = gateway._Rest("fake", discord.request, discord.patience)
            client = gateway._Gateway("fake", "1", {}, rest, discord.connect, discord.sleep,
                                      places=self.places)

            async def collect(notify):
                await gateway._run(client, self.places, notify)

            async with patiently(self, lambda: (said, len(written()), lalia.asked[-3:])):
                async with asyncio.TaskGroup() as group:
                    group.create_task(mirror.mirror(self.places, lalia, collect))
                    group.create_task(owner())

        lalia.asked.clear()
        try:
            asyncio.run(check())
        except* Broken:
            pass
        finally:
            discord.wire = None
            discord.end()
        self.assertEqual(len([line for line in said if line.startswith("All old")]), 1)

    def test_the_program_tells_of_a_newer_roster_between_two_answers(self):
        class Process:
            def __init__(self, *answers):
                self.stdout, self.stderr = asyncio.StreamReader(), asyncio.StreamReader()
                self.stdin = self
                self.answers = [part.encode() for part in answers]
                self.stderr.feed_eof()

            def write(self, data):
                self.stdout.feed_data(self.answers.pop(0))
                if not self.answers:
                    self.stdout.feed_eof()

        async def check():
            said, renewed = [], []
            driver = mirror.Driver(Process(
                "start unreachable\nroster\nroom 400\nok\n", "name 61\nroster\nok\nroster\n"),
                said.append)
            driver.renewed = lambda: renewed.append(1)
            self.assertEqual(await driver.ask("room"), ["room 400"])
            self.assertEqual(await driver.ask("called 2"), ["name 61"])
            with self.assertRaises(mirror.MirrorError):
                await driver.ended()
            self.assertEqual(len(renewed), 3)
            self.assertEqual(said, ["auth.wilk.dev does not answer now. The bridge goes on with "
                                    "the channels and people that it knows."])

        asyncio.run(check())


if __name__ == "__main__":
    unittest.main()
