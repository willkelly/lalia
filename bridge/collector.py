"""Run one private Discord collector, or connect its outbox to SSH stdio."""

import asyncio
from functools import partial
import grp
import json
import os
from pathlib import Path
import re
import select
import socket
import stat
import sys


SOCKET = Path("/run/lalia-discord/outbox.sock")
STATE = Path("/var/lib/lalia-discord")
SIGNER = Path("/opt/lalia-discord/lalia-discord")


def connect(path=SOCKET):
    """Forced SSH command as lalia-outbox. Bound both queues independently."""
    with socket.socket(socket.AF_UNIX) as client:
        client.connect(str(path))
        client.setblocking(False)
        os.set_blocking(1, False)
        page = reply = b""
        reading = True
        while True:
            readers = [] if page else [client]
            writers = [1] if page else []
            if reply:
                writers.append(client)
            elif reading:
                readers.append(0)
            readable, writable, _ = select.select(readers, writers, [])
            if client in readable:
                page = client.recv(65536)
                if not page:
                    return
            if 1 in writable:
                page = page[os.write(1, page):]
            if 0 in readable:
                reply = os.read(0, 4096)
                if not reply:
                    # Forward EOF after the final receipt, but drain any
                    # remaining output before the collector closes its end.
                    client.shutdown(socket.SHUT_WR)
                    reading = False
            if client in writable:
                reply = reply[client.send(reply):]


async def listen(serve, path, group):
    """Only the collector can replace the socket in this directory."""
    directory = path.parent.lstat()
    if (not stat.S_ISDIR(directory.st_mode) or directory.st_uid != os.geteuid()
            or stat.S_IMODE(directory.st_mode) != 0o750):
        raise PermissionError("Private outbox directory required")
    # systemd creates the directory with the collector's primary group.
    # Share only this directory and socket with the supplementary group.
    os.chown(path.parent, -1, group)
    server = await asyncio.start_unix_server(serve, path, limit=128, start_serving=False)
    try:
        os.chown(path, -1, group)
        path.chmod(0o660)
        await server.start_serving()
        return server
    except BaseException:
        server.close()
        raise


def configuration(directory):
    def read(name, limit):
        with (directory / name).open("rb") as file:
            data = file.read(limit + 1)
        if not data or len(data) > limit:
            raise ValueError
        return data

    config = json.loads(read("config", 256 * 1024))
    if (set(config) != {"guild", "baselines", "genesis"}
            or not re.fullmatch("[a-f0-9]{64}", config["genesis"])
            or not 1 <= len(config["baselines"]) <= 4096):
        raise ValueError
    token = read("token", 4096).decode("ascii").removesuffix("\n")
    return config, token


def options(args):
    if len(set(args)) != len(args) or set(args) - {"--channel-titles", "--full-history"}:
        raise ValueError("Invalid collector arguments")
    return {"channel_titles": "--channel-titles" in args, "full_history": "--full-history" in args}


async def run(*, channel_titles=False, full_history=False):
    if __package__:
        from . import delivery, gateway, spool
    else:
        import delivery
        import gateway
        import spool

    config, token = configuration(Path(os.environ["CREDENTIALS_DIRECTORY"]))
    signer = partial(delivery.sign, SIGNER, STATE / "bridge.key", config["genesis"])
    db = spool.Spool(STATE, config["guild"],
                     title_channels=config["baselines"].keys() if channel_titles else ())
    try:
        outbox = delivery.Outbox(db, signer)
        server = await listen(outbox.serve, SOCKET, grp.getgrnam("lalia-outbox").gr_gid)
        async with server:
            await gateway.collect(token, config["guild"], config["baselines"],
                                   db, outbox.changed.set, channel_titles=channel_titles,
                                   full_history=full_history)
    finally:
        db.close()


if __name__ == "__main__":
    os.umask(0o077)
    try:
        if sys.argv[1:] == ["connect"]:
            connect()
        else:
            asyncio.run(run(**options(sys.argv[1:])))
    except Exception:
        sys.exit("Discord collector stopped. Check configuration, service access and storage.")
