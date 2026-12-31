"""Whether a bot may read the texts of messages. Python 3.11+, nothing to install.

    python3 bridge/rights.py

asks for the bot's token without showing it, and sends one request to Discord.
It prints two bits and a yes or no: no token, no name, no ID.
"""

from contextlib import closing
import getpass
import http.client
import json
import sys


USER_AGENT = "DiscordBot (https://discord.com/developers, Lalia-1.0)"
# The application's flags for that right: for a bot on 100 servers or more, and for a smaller one.
BITS = {18: "for a bot on 100 servers or more", 19: "for a smaller bot"}
REFUSED = {
    401: "Discord does not accept the bot token",
    403: "The bot may not read a channel. It needs View Channel and Read Message History",
    404: "Discord does not know a channel, or the bot is not on its server",
}


class Oversized(Exception):
    pass


def request(token, path, *, connection=http.client.HTTPSConnection):
    """Read only: no method and no body can be given. The one exception for
    chosen channels lives separately in sending.write."""
    # http.client performs one request, with neither redirects nor proxy discovery.
    with closing(connection("discord.com", timeout=20)) as client:
        client.request("GET", "/api/v10" + path, headers={
            "Authorization": "Bot " + token,
            "User-Agent": USER_AGENT,
        })
        with client.getresponse() as response:
            limit = 16 * 1024 * 1024
            body = response.read(limit + 1)
            if len(body) > limit:
                raise Oversized
            return response.status, response.headers, body


def bits(application):
    """Each bit, and whether it is set. None if Discord did not say."""
    flags = application.get("flags") if isinstance(application, dict) else None
    return {bit: bool(flags >> bit & 1) for bit in BITS} if type(flags) is int else None


def main(ask=getpass.getpass, request=request):
    """True if the bot has the right. Nothing of an error's text is printed: it could hold the token."""
    try:
        status, _, body = request(ask("Bot token (not shown): ").strip(), "/applications/@me")
        found = bits(json.loads(body)) if status == 200 else None
    except (OSError, http.client.HTTPException, Oversized, ValueError) as error:
        print(f"No answer that can be read: {type(error).__name__}")
        return False
    if found is None:
        print(REFUSED[401] if status == 401 else f"Discord did not name the bits. Status {status}")
        return False
    for bit, there in found.items():
        print(f"Bit {bit}, {BITS[bit]}: {'yes' if there else 'no'}")
    print(f"The bot may read the texts of messages: {'yes' if any(found.values()) else 'no'}")
    return any(found.values())


if __name__ == "__main__":
    sys.exit(0 if main() else 1)
