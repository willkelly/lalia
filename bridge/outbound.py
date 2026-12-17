"""Pure policy for one opted-in Lalia → Discord text route.

The existing writer must supply verified new-post events, not snapshot rows.
In particular, public_sender_name is a sender-approved export name bound to
the post. Neither a local contact label nor a display hint authorizes export.
"""

from dataclasses import dataclass
import re
import unicodedata


SUPPRESS_EMBEDS = 1 << 2
_FIELDS = frozenset({"network_id", "chat", "scope", "origin", "kind", "new",
                     "event_id", "public_sender_name", "text"})


def _digest(value):
    return isinstance(value, str) and re.fullmatch("[0-9a-f]{64}", value)


def _fits(value, limit):
    # Bound supplementary characters conservatively, without slicing a post.
    if not isinstance(value, str) or not 1 <= len(value) <= limit or not value.strip():
        return False
    try:
        return len(value.encode("utf-16-le")) <= 2 * limit
    except UnicodeError:
        return False


def _username(name):
    # Apply both Lalia's 128-byte label bound and the webhook name limit.
    if (not _fits(name, 80) or not name.isprintable() or name != name.strip()
            or "  " in name or len(name.encode()) > 128):
        raise ValueError("Invalid public sender name")
    # Check compatibility spellings too; never rewrite the sender's name.
    folded = unicodedata.normalize("NFKC", name).casefold()
    if (any(part in folded for part in ("discord", "clyde", "@", "#", ":", "```"))
            or folded in ("everyone", "here")
            or not any(unicodedata.category(c)[0] in "LNPS" and c != "\u2800"
                       for c in folded)):
        raise ValueError("Unsupported webhook name")
    return name


@dataclass(frozen=True, kw_only=True, repr=False)
class Route:
    """Opt in one immutable source on one network, never a display label."""

    network_id: str
    guild_id: str
    channel_id: str
    enabled: bool = False

    def __post_init__(self):
        for value in (self.guild_id, self.channel_id):
            if (not isinstance(value, str) or not re.fullmatch("[1-9][0-9]{0,19}", value)
                    or int(value) >= 2**64):
                raise ValueError("Invalid Discord ID")
        if not _digest(self.network_id) or type(self.enabled) is not bool:
            raise ValueError("Invalid outbound mapping")

    def payload(self, post: dict, *, destination: tuple[str, str], delivery: str) -> dict | None:
        """Return only the webhook body, or None for an ineligible event.

        Match the independently verified (guild_id, channel_id) of the target.
        Supply the writer's delivery status for (route, signed event_id), never
        a client ID, timestamp or content hash. Serialize decisions and record
        an attempt durably before dispatch. An interrupted attempt is uncertain:
        reconcile it rather than replaying it. This function records nothing.

        Invalid keys, names and text on eligible posts raise ValueError for
        review rather than silently losing data or substituting an identity.
        """
        if (not self.enabled or destination != (self.guild_id, self.channel_id)
                or delivery != "unattempted" or not isinstance(post, dict)
                or post.keys() != _FIELDS or post["network_id"] != self.network_id
                or post["chat"] != f"#discord-{self.guild_id}-{self.channel_id}"
                or post["scope"] != "public"
                or post["origin"] != "native" or post["kind"] != "text"
                or post["new"] is not True):
            return None
        if not _digest(post["event_id"]):
            raise ValueError("Invalid signed event ID")
        content = post["text"]
        if (not _fits(content, 2000)
                or any(unicodedata.category(c) == "Cc" and c not in "\t\n\r" for c in content)):
            raise ValueError("Invalid or oversized webhook content")
        return {
            "username": _username(post["public_sender_name"]),
            "content": content,
            "allowed_mentions": {"parse": []},
            "flags": SUPPRESS_EMBEDS,
        }
