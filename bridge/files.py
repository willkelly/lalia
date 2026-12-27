"""Give saved Discord files in place, for the messages that Lalia has already.

doc/design/bridge-import.md, "The files of old messages", has the rules. The
reader works for both earlier grabs and new files. In the folder lie dated
lists, one JSON object per line, and the
files that they name. The list without a date is the working list of the
program that saved them, and not looked at.
"""

import asyncio
from collections import namedtuple
import contextlib
import hashlib
import json
import os
from pathlib import Path
import re
import threading


AWAY = ("The saved files in {} cannot be read now. Put the folder back or mount its disk, then start "
        "again. Nothing is lost, and new messages come meanwhile.")
CHANGED = "it is not there, or not as it was saved"
NOT_SAVED = "the list says that it was not saved"
READING = "A saved file is still being read. New messages come meanwhile, and this goes on by itself."
_LIST = re.compile(r"manifest-(\d{4}-\d\d-\d\d(T\d{6}Z)?)\.jsonl")

Copy = namedtuple("Copy", "stamp path size sha256", defaults=[None] * 3)  # Only a stamp: not saved.


class Away(Exception):
    """Nobody can say now whether a file is there. A text, if there is one, is for the owner."""


def _line(stamp, line):
    """The file that a line of a list names, with its message and channel. ValueError if
    it cannot be read, such as one that is cut off."""
    line = json.loads(line)
    try:
        ids = [line[key] for key in ("attachment_id", "message_id", "channel_id")]
        status, copy = line["status"], Copy(stamp)
        if status == "saved":
            copy = Copy(stamp, line["path"], line["bytes"], line["sha256"])
    except (KeyError, TypeError) as error:
        raise ValueError from error
    if not all(type(one) is str and re.fullmatch("[0-9]{1,20}", one) for one in ids) or (
            type(status) is not str) or (
            status == "saved" and [*map(type, copy)] != [str, str, int, str]):
        raise ValueError
    return *ids, copy


class SavedFiles:
    def __init__(self, folder):
        self.folder = Path(folder)

    def lists(self):
        """The newest first, each with its date."""
        try:
            found = [(match[1], path) for path in self.folder.iterdir()
                     if (match := _LIST.fullmatch(path.name))]
        except OSError:
            return []
        return sorted(found, reverse=True)

    def read(self):
        """For each message, the newest first, its channel and its files, each with
        its copies, the newest first."""
        lists, messages = self.lists(), {}
        if not lists:
            raise Away
        self.latest, marker = lists[0]
        self.marker = marker.name
        for stamp, path in lists:
            try:
                with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW), "rb") as opened:
                    lines = opened.read().removesuffix(b"\n").split(b"\n")
            except OSError as error:
                raise Away from error
            for number, line in enumerate(lines, 1):
                try:
                    file, message, channel, copy = _line(stamp, line)
                except ValueError:
                    # Not the line itself, and not the error: it could hold a name.
                    raise Away(f"Line {number} of the list {path.name} cannot be read. No saved "
                               "file gets to its message until that is mended.") from None
                messages.setdefault(message, (channel, {}))[1].setdefault(file, []).append(copy)
        return sorted(messages.items(), key=lambda item: -int(item[0]))

    def whole(self, copy):
        """Where it lies, if it is still what was saved, or None. A file that is not there
        is looked for once more after its folder was seen: that may just have come back."""
        if copy.path is None:
            return None
        for _ in range(2):
            try:
                return self._look(copy)
            except (FileNotFoundError, IsADirectoryError, NotADirectoryError) as error:
                if not self.lists():
                    raise Away from error
            except OSError as error:
                raise Away from error
        return None

    def _look(self, copy):
        folder = self.folder.resolve(strict=True)
        path = (folder / copy.path).resolve()
        if not path.is_relative_to(folder):
            return None
        with open(path, "rb") as file:
            same = hashlib.file_digest(file, "sha256").hexdigest() == copy.sha256
            return path if same and file.tell() == copy.size else None


async def apart(run, *args):
    """On a thread that nobody waits for, not even the end of the bridge: a disk that is
    gone can hold it as long as it likes."""
    loop, answer = asyncio.get_running_loop(), asyncio.get_running_loop().create_future()

    def told(result, error):
        if answer.done():
            return
        if error is None:
            answer.set_result(result)
        else:
            answer.set_exception(error)

    def work():
        result = error = None
        try:
            result = run(*args)
        except Exception as failed:
            error = failed
        with contextlib.suppress(RuntimeError):  # The bridge has ended.
            loop.call_soon_threadsafe(told, result, error)

    threading.Thread(target=work, daemon=True).start()
    return await answer


def _current(note, stamp):
    """Only a later list can help a file that was not taken."""
    return note is not None and (note[1] is None or note[0] >= stamp)


class _Progress:
    def __init__(self, listed, show):
        # One weight per ID, from its newest saved copy, even if an older one wins.
        self.show, self.left = show, {}
        for _, (_, saved) in listed:
            for file, copies in saved.items():
                if file not in self.left or copies[0].stamp > self.left[file][0]:
                    size = next((max(0, c.size) for c in copies if c.size is not None), 0)
                    self.left[file] = copies[0].stamp, size
        self.count = len(self.left)
        self.total = sum(size for _, size in self.left.values())
        self.read = self.missing = 0
        self.percent = None

    def saved(self, notes):
        if not self.count:
            return
        for file, note in notes.items():
            if file in self.left and _current(note, self.left[file][0]):
                self.read += self.left.pop(file)[1]
                self.missing += note[1] is not None
        done = self.count - len(self.left)
        percent = self.read * 100 // self.total if self.total else done * 100 // self.count
        if self.left:  # Zero-byte files can still be waiting.
            percent = min(percent, 99)
        if percent != self.percent:
            self.percent = percent
            self.show(f"Files: {percent} % read, {done:,} of {self.count:,}, {self.missing:,} not saved")


async def give(places, driver, files, noted):
    """Until every message has its files that can be taken. One with a file that cannot be
    read now waits for the next start, and holds nobody up. noted: before the notes say that
    a file is given."""
    await places.old_written.wait()
    try:
        listed = await apart(files.read)
        notes = places.file_notes()
        progress = _Progress(listed, places.progress)
        progress.saved(notes)
        for message, (channel, saved) in listed:
            left = {file: copies for file, copies in saved.items()
                    if not _current(notes.get(file), copies[0].stamp)}
            if left and (home := places.file_home(channel, message)):
                try:
                    judged = await _give_to(message, home, left, driver, files)
                    await noted()
                    places.filed(judged)
                    notes.update(judged)
                    progress.saved(judged)
                except Away:
                    if not await apart(files.lists):
                        raise
    except Away as away:
        places.tell(str(away) or AWAY.format(files.folder))
    else:
        places.tell(places.files({file for _, (_, saved) in listed for file in saved}))
        # The walk can end with unanswered files, even ones of zero bytes.
        if progress.count and not progress.left:
            places.files_done()


async def _give_to(message, home, saved, driver, files, turn=None):
    """One edit, once all files were looked at. For each the newest list that has it, and
    why it is not taken, or None."""
    judged = {file: (copies[0].stamp, CHANGED if any(copy.path is not None for copy in copies) else NOT_SAVED)
              for file, copies in saved.items()}
    there = [(file, path) for file, copies in saved.items() for copy in copies
             if (path := await apart(files.whole, copy))]
    if there:
        pairs = " ".join(f"{file} {str(path).encode().hex()}" for file, path in there)
        async with turn or contextlib.nullcontext():
            told = await driver.files(f"files {home} {message} {pairs}", READING)
        if told == ["wait"]:
            raise Away
        answers = {file: why for _, file, *why in (line.split(" ", 2) for line in told)}
        for file in {file for file, _ in there}:
            stamp, _ = judged.pop(file)
            if file in answers:  # Else Lalia does not have the message yet.
                judged[file] = stamp, *(answers[file] or [None])
    return judged
