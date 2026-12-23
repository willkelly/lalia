"""Show a Discord server live in Lalia, as doc/design/bridge.md, step 2.

The gateway fills the spool, and this module empties it into the Rust driver.
A row leaves the spool only after Lalia has saved it, so a crash at any point
repeats rows, and the driver answers a repeated row like a new one.
"""

import asyncio
from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import stat
import sys
import traceback

if __package__:
    from . import gateway
    from .channels import discord_id
    from .inbox import ODD, files
    from .places import Places
else:
    import gateway
    from channels import discord_id
    from inbox import ODD, files
    from places import Places


SLOW = "slow"
SAID = {
    gateway.NO_HISTORY: """
Discord shows no old messages of a channel that seems to have some. Perhaps the
bot lacks the right "Read Message History". Then messages that are written while
this is closed are missing.
""",
    gateway.WAITING: "Discord does not answer now, or asks to wait. This "
                     "goes on by itself.",
    gateway.LEFT: "The bot is not in this Discord server, or may not list its channels. "
                  "This goes on by itself when it is.",
    SLOW: "Lalia is still reading what it has saved. This goes on by itself.",
}


class MirrorError(Exception):
    """Safe to report without disclosing a message."""


def milliseconds(value):
    if value is None:
        return "-"
    since = datetime.fromisoformat(value) - datetime(1970, 1, 1, tzinfo=timezone.utc)
    return since // timedelta(milliseconds=1)


def shown(row, title=None):
    """Nothing is left out silently, although only text is mirrored for now."""
    body = [part for part in (row["content"], files(len(row["attachments"]))) if part]
    return "\n".join([*([title] if title else []), *(body or [ODD])])


def line(row, home, places):
    target = f"{home} {row['message_id']}"
    if row["deleted"]:
        return f"gone {target}"
    text = shown(row, places.title(row)).encode().hex()
    return (f"put {target} {row['author_name'].encode().hex() or '-'} {text} "
            f"{places.answers(row) or '-'} {milliseconds(row['edited_timestamp'])}")


class Driver:
    """The Rust side. It alone holds the keys and the stores."""

    patience = 5  # Seconds until a person is told why nothing happens. No limit.

    def __init__(self, process, tell):
        self.process = process
        self.tell = tell
        self.turn = asyncio.Lock()

    @classmethod
    async def start(cls, *command, tell=lambda what: None):
        return cls(await asyncio.create_subprocess_exec(
            *command, stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE, limit=2**20), tell)

    async def ask(self, text):
        """The lines before the ok. A driver that stops says why, without a message."""
        async with self.turn:
            slow = asyncio.get_running_loop().call_later(self.patience, self.tell, SLOW)
            self.process.stdin.write(text.encode() + b"\n")
            try:
                return await self.answer()
            finally:
                slow.cancel()

    async def answer(self):
        lines = []
        while (answer := await self.process.stdout.readline()) != b"ok\n":
            if not answer.endswith(b"\n"):
                reason = (await self.process.stderr.read()).decode(errors="replace").strip()
                raise MirrorError(f"Lalia stopped taking messages. {reason}".strip())
            lines.append(answer.decode().rstrip("\n"))
        return lines

    async def close(self):
        self.process.stdin.close()
        await self.process.wait()


async def have(places, driver, channel, name):
    """Make the channel in Lalia, or rename it. False if Lalia refuses."""
    if refusal := await driver.ask(f"channel {channel} {name.encode().hex()}"):
        places.refused(channel, name, refusal[0].removeprefix("no "))
        return False
    places.has(channel, name)
    return True


async def deliver(places, changed, driver, wrote=lambda count: None):
    while True:
        changed.clear()
        for channel, name in places.unnamed():
            await have(places, driver, channel, name)
        while rows := places.pending():
            home, made = places.home(rows[0]["channel_id"])
            # Only a message makes a channel, not one that is gone already.
            if not made and not all(row["deleted"] for row in rows):
                if not (made := await have(places, driver, home, places.name(home))):
                    continue
            for row in rows:
                if made:
                    await driver.ask(line(row, home, places))
                places.ack([row])
            wrote(len(rows))
        await changed.wait()


async def mirror(places, driver, collect, wrote=lambda count: None):
    """Run until one side fails. collect gets the wakeup for new rows."""
    changed = asyncio.Event()
    async with asyncio.TaskGroup() as group:
        group.create_task(deliver(places, changed, driver, wrote))
        group.create_task(collect(changed.set))


def private(path):
    info = path.lstat()
    if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.geteuid()
            or stat.S_IMODE(info.st_mode) & 0o077):
        raise MirrorError(f"{path.name} must be readable only by you")
    return path.read_text().strip()


async def run(binary, directory):
    """directory holds server, token and the profiles of the trial."""
    guild = discord_id(private(directory / "server"))
    token = private(directory / "token")
    places = Places(directory / "spool", guild, tell=say)
    total = 0

    def wrote(count):
        nonlocal total
        total += count
        print(f"Messages and changes written to Lalia: {total}", flush=True)

    async def collect(notify):
        await gateway.collect(token, guild, {}, places, notify, tell=say, places=places)

    try:
        driver = await Driver.start(binary, "run", directory, tell=say)
        try:
            await mirror(places, driver, collect, wrote)
        finally:
            await driver.close()
    finally:
        places.close()


def say(what):
    print(SAID.get(what, what), flush=True)


def setup(directory, guild):
    with open(directory / "server", "x", opener=lambda p, f: os.open(p, f, 0o600)) as file:
        file.write(discord_id(guild))


def main(args):
    try:
        match args:
            case ["setup", directory]:
                setup(Path(directory), sys.stdin.read().strip())
            case ["run", binary, directory]:
                asyncio.run(run(binary, Path(directory)))
            case _:
                sys.exit("usage: mirror.py setup DIR | run DRIVER DIR")
    except* (MirrorError, gateway.GatewayError) as errors:
        sys.exit("\n".join(str(error) for error in errors.exceptions))
    except* Exception as errors:
        # The text of another error could hold a part of a message.
        while isinstance(errors, ExceptionGroup):
            errors = errors.exceptions[0]
        place = traceback.extract_tb(errors.__traceback__)[-1]
        sys.exit(f"{type(errors).__name__} in {Path(place.filename).name}, line {place.lineno}")


if __name__ == "__main__":
    os.umask(0o077)
    main(sys.argv[1:])
