"""What of a Lalia post can appear in a bot message. No paths or file names."""

from dataclasses import dataclass
from hashlib import sha256
import re

if __package__:
    from .channels import discord_id
else:
    from channels import discord_id


REST = "… (the rest is in Lalia)"


def normalized(text):
    return text.replace("\r\n", "\n").replace("\r", "\n").strip()


def _name(name):
    return re.sub(r"([\\*_~`|<>\[\]()#])", r"\\\1", " ".join(name.split())[:128])


def _key(value):
    if not re.fullmatch("[a-f0-9]{96}", value):
        raise ValueError("Invalid Lalia message key")
    return value


def _text(value):
    return "" if value == "-" else bytes.fromhex(value).decode()


@dataclass(frozen=True, repr=False)
class Post:
    channel: str
    key: str
    place: int
    name: str
    text: str
    deleted: bool = False
    files: int = 0
    poll: bool = False
    newer: bool = False
    reply: str | None = None
    thread: str | None = None
    answering: str = ""

    @classmethod
    def read(cls, line):
        (word, channel, key, place, name, text, deleted, files, poll, newer, reply,
         thread, writer) = line.split(" ")
        if word != "person" or not {deleted, poll, newer} <= {"0", "1"} or int(files) < 0:
            raise ValueError("Invalid answer to people")
        if reply.startswith("@"):
            _key(reply[1:])
        elif reply != "-":
            discord_id(reply)
        return cls(discord_id(channel), _key(key), int(place), _text(name), _text(text),
                   deleted == "1", int(files), poll == "1", newer == "1",
                   None if reply == "-" else reply, None if thread == "-" else discord_id(thread),
                   _text(writer))

    def nonce(self):
        return sha256(bytes.fromhex(_key(self.key))).hexdigest()[:25]

    def body(self, fallback):
        prefix = f"**{_name(self.name)}**: "
        if fallback:
            prefix = f"> answering {_name(self.answering) or 'a message in Lalia'}\n" + prefix
        suffix = ""
        if self.files:
            suffix += f"\n{self.files} file{'s' if self.files != 1 else ''} in Lalia"
        if self.poll:
            suffix += "\nA poll in Lalia"
        if self.newer:
            suffix += "\nMore in Lalia"
        # Count UTF-16 units and shorten only the text, at a character boundary.
        room = 4000 - len((prefix + suffix).encode("utf-16-le"))
        text = normalized(self.text)
        encoded = text.encode("utf-16-le")
        if len(encoded) > room:
            text = encoded[:room - 2 * len(REST)].decode("utf-16-le", "ignore") + REST
        return normalized(prefix + text + suffix)
