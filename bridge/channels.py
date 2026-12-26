"""Discord source validation and event-driven channel metadata refreshes."""

import asyncio
from dataclasses import dataclass
from enum import Enum, auto
import logging
import re
import unicodedata


CHANNEL_NAME_CHANGE = 4


def discord_id(value):
    if (not isinstance(value, str) or not re.fullmatch(r"[1-9][0-9]{0,19}", value)
            or int(value) >= 2**64):
        raise ValueError("Invalid Discord ID")
    return value


def webhook_echo(message, application):
    """The authenticated bot application owns all of our managed hooks."""
    if (application is None or message.get("webhook_id") is None
            or message.get("application_id") != application):
        return False
    discord_id(message["webhook_id"])
    return True


# Rust publication_control, plus surrogate code points (not valid UTF-8).
_CONTROL = re.compile(r"[\x00-\x1f\x7f-\x9f\u00ad\u061c\u200b\u200e\u200f"
                      r"\u2028-\u202e\u2060\u2066-\u2069\ud800-\udfff\ufeff]")
# Match discord::contains_url, including schemes without an authority.
_URL = re.compile(r"//|[Ww]{3}\.|(?<![A-Za-z0-9+.-])[A-Za-z][A-Za-z0-9+.-]*:\S")


_EPOCH = 1_420_070_400_000


def snowflake(ms):
    """The smallest Discord ID of a moment."""
    return str((ms - _EPOCH) << 22)


def milliseconds(snowflake):
    """The moment of a Discord ID."""
    return (int(snowflake) >> 22) + _EPOCH


def valid_title(name):
    # 100 Unicode scalars fit the signer's 400-byte UTF-8 limit.
    return (isinstance(name, str) and 1 <= len(name) <= 100 and not name.isspace()
            and not _CONTROL.search(name) and not _URL.search(name))


_BLANK = "\u115f\u1160\u2800\u3164\uffa0"  # Letters and symbols that show nothing.


def _signs(text):
    """The visible signs. An emoji can be made of many characters."""
    signs = []
    for c in text:
        flag = "\U0001f1e6" <= c <= "\U0001f1ff"
        if signs and (
                unicodedata.category(c)[0] == "M" or "\U0001f3fb" <= c <= "\U0001f3ff"
                or "\U000e0020" <= c <= "\U000e007f" or "\u200d" in (c, signs[-1][-1])
                or flag and len(signs[-1]) == 1 and "\U0001f1e6" <= signs[-1] <= "\U0001f1ff"):
            signs[-1] += c
        else:
            signs.append(c)
    return signs


def shown_name(name, channel):
    """A Discord channel's name without what no name may have. Never an
    identity: two channels may have the same one, and any may change."""
    name = _CONTROL.sub("", name).strip() if isinstance(name, str) else ""
    if all(c in _BLANK or unicodedata.category(c)[0] in "CMZ" for c in name):
        return f"discord {channel}"
    return name


def fitted(name, channel, room):
    """The one form in which Lalia gets that name, in so many bytes. Only the
    core knows how many: the bridge's program says it."""
    if len(name.encode()) <= room:
        return name
    signs = _signs(name)
    while len("".join([*signs, "…"]).encode()) > room and signs:
        signs.pop()
    return "".join([*signs, "…"]) if signs else f"discord {channel}"


class _Phase(Enum):
    INITIAL = auto()  # History owns the first GET.
    TRACKING = auto()
    CONFIRMING = auto()  # Trust the next GET unless a different hint arrives.


@dataclass
class _Channel:
    published: str | None = None
    hint: str | None = None
    phase: _Phase = _Phase.INITIAL


class ChannelTitles:
    """Coalesce refreshes for the Gateway's configured channels in one guild.

    The collector serializes GETs with its history turns. A conflicting live
    event during a GET schedules one more turn for that channel.
    """

    def __init__(self):
        self.changed = asyncio.Event()
        self._channels = {}
        self._dirty = {}
        self._reading: tuple[str, _Channel] | None = None

    def reset(self):
        # Fresh READY: the normal history sweep will check every channel.
        self._channels.clear()
        self._dirty.clear()
        self.changed.clear()

    def resume(self):
        # Another collector may have seen an intervening rename. Reassert
        # even an unchanged title once, sharing the GET with replayed hints.
        for channel, state in self._channels.items():
            state.published = None
            self.refresh(channel)

    def refresh(self, channel, name=None):
        state = self._channels.setdefault(channel, _Channel())
        if name is not None:
            if name == state.hint:
                return  # Duplicate signals don't restart confirmation.
            reading = self._reading is not None and self._reading[1] is state
            if not reading and state.hint is None and name == state.published:
                return
            state.hint = name
            if state.phase is _Phase.CONFIRMING:
                state.phase = _Phase.TRACKING
        if state.phase is _Phase.INITIAL:
            return  # Keep the hint for the initial GET without queuing a second one.
        self._dirty[channel] = name
        self.changed.set()

    def next_channel(self):
        return next(iter(self._dirty), None)

    def _consume(self, channel):
        self._dirty.pop(channel, None)
        if not self._dirty:
            self.changed.clear()

    def begin(self, channel):
        if self._reading is not None:
            raise RuntimeError("Overlapping Discord metadata requests")
        self._consume(channel)
        state = self._channels.setdefault(channel, _Channel())
        if state.phase is _Phase.INITIAL:
            state.phase = _Phase.TRACKING
        self._reading = channel, state

    def _end(self, channel):
        if self._reading is None or self._reading[0] != channel:
            return None
        _, state = self._reading
        self._reading = None
        # READY replaces the channel state, even if a hint has already
        # recreated an entry for this same ID while the GET was running.
        return state if self._channels.get(channel) is state else None

    def abort(self, channel):
        if self._end(channel) is not None:
            self.refresh(channel)

    def finish(self, channel, name):
        state = self._end(channel)
        if state is None:
            return False
        if channel in self._dirty:  # A new signal arrived during the GET.
            if self._dirty[channel] is None or self._dirty[channel] != name:
                return False
            self._consume(channel)
        elif state.hint is not None and state.hint != name and state.phase is _Phase.TRACKING:
            # REST may lag the triggering dispatch, or the dispatch may be
            # an old replay. Verify once more, then trust REST, not the hint.
            state.phase = _Phase.CONFIRMING
            self.refresh(channel)
            return False
        state.hint = None
        state.phase = _Phase.TRACKING
        if not valid_title(name):
            logging.getLogger(__name__).warning(
                "Skipped an unsupported Discord channel name; message sync continues.")
            return False
        if state.published == name:
            return False
        state.published = name
        return True
