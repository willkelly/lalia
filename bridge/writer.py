"""One local General writer. Return only page-specific receipts to collectors."""

import asyncio
from contextlib import asynccontextmanager, AsyncExitStack, contextmanager
import fcntl
import json
import os
from pathlib import Path
import re
import socket
import stat
import sys

if __package__:
    from .delivery import CONFIRM, INTERRUPT, MAX_REQUEST, PREPARE, DeliveryError, decode, receipt, valid
else:
    from delivery import CONFIRM, INTERRUPT, MAX_REQUEST, PREPARE, DeliveryError, decode, receipt, valid


def notify(message):
    if address := os.environ.get("NOTIFY_SOCKET"):
        if address.startswith("@"):
            address = "\0" + address[1:]
        with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as status:
            status.sendto(message, address)


class Writer:
    def __init__(self, child):
        self.child = child
        self.lock = asyncio.Lock()
        self.seq = 0
        self.pending = None
        self.prepared = asyncio.Event()
        self.confirmed = asyncio.Event()
        self.available = asyncio.Event()
        self.available.set()
        self.waiting = {}
        self.status = None

    def ready(self):
        self.status = self.current_status()
        notify(b"READY=1\nSTATUS=" + self.status)

    def current_status(self):
        if not self.prepared.is_set():
            return b"Verifying Discord history; both outboxes retained."
        if self.waiting:
            pages = sum(self.waiting.values())
            unit = "page" if pages == 1 else "pages"
            return f"Waiting for another device to hold a copy ({pages} {unit}).".encode()
        return b"Listening for Discord pages."

    def update_status(self):
        if self.status is not None and self.status != self.current_status():
            self.status = self.current_status()
            notify(b"STATUS=" + self.status)

    async def drain(self):
        # Consume unsolicited updates even when both outboxes are idle.
        async for line in self.child.stdout:
            view = json.loads(line)
            if view.get("discord_preparing") is True and not view.get("network_read_only"):
                self.prepared.clear()
            else:
                self.prepared.set()
            if view.get("discord_pending") is True and not view.get("network_read_only"):
                self.confirmed.clear()
            else:
                self.confirmed.set()
            self.update_status()
            seq = view["seq"]
            if seq is None:
                continue
            if (type(seq) is not int or seq != self.seq
                    or self.pending is None or self.pending.done()):
                raise DeliveryError("Unexpected driver response")
            self.pending.set_result(view)
        raise DeliveryError("Driver stopped")

    async def submit(self, scope, page):
        prepare = page.startswith(PREPARE)
        batch = decode(page.removeprefix(PREPARE))
        if prepare and any(part is not None for part in batch["parts"]):
            raise DeliveryError("Unexpected preparation body")
        while True:
            async with self.lock:
                view = await self.append(scope, batch)
            kind = view.get("error_kind")
            if view.get("network_read_only"):
                raise DeliveryError("Storage unavailable")
            if isinstance(view["error"], str) and view["error"]:
                if prepare and kind == "discord_split":
                    return receipt(page, b"split")
                if prepare and kind == "discord_future_title":
                    return receipt(page, b"future_title")
                if kind == "discord_incomplete":
                    if prepare:
                        return receipt(page, b"prepared")
                    if view.get("discord_preparing") is True:
                        await self.prepared.wait()
                        continue
            elif view["error"] is None and kind is None:
                if prepare:
                    return receipt(page, b"prepared")
                if view.get("discord_preparing") is False:
                    if view.get("discord_pending") is False:
                        return receipt(page, b"stored")
                    if view.get("discord_pending") is True:
                        return receipt(page, b"held")
            raise DeliveryError("Driver refused a page")

    async def confirm(self, scope, request, interrupt):
        # Only one peer claim is active. Serialize these waits, never local
        # submissions. An interrupt must not cancel an in-flight pipe reply.
        count, page = request.removeprefix(CONFIRM).split(b" ", 1)
        if not re.fullmatch(b"[1-9][0-9]{0,18}", count):
            raise DeliveryError("Invalid outstanding claim count")

        async def ready(event):
            while not interrupt.done() and not event.is_set():
                async with asyncio.TaskGroup() as tasks:
                    wake = tasks.create_task(event.wait())
                    await asyncio.wait((interrupt, wake), return_when=asyncio.FIRST_COMPLETED)
                    wake.cancel()
            return not interrupt.done()

        self.waiting[interrupt] = int(count)
        self.update_status()
        try:
            if await ready(self.available):
                self.available.clear()
                try:
                    while True:
                        reply = await self.submit(scope, page)
                        if reply == receipt(page, b"stored"):
                            return receipt(request, b"stored")
                        if reply != receipt(page, b"held"):
                            raise DeliveryError("Unexpected confirmation response")
                        # A push may mean withdrawal or another collector's
                        # proof. Only another exact submission can release.
                        if not await ready(self.confirmed):
                            break
                finally:
                    self.available.set()
            return receipt(request, b"interrupted")
        finally:
            del self.waiting[interrupt]
            self.update_status()

    async def append(self, scope, batch):
        return await self.request({"op": "discord", "chat": "#general",
                                   "authorization": scope, **batch})

    async def request(self, command):
        self.seq += 1
        self.pending = asyncio.get_running_loop().create_future()
        request = {**command, "seq": self.seq}
        self.child.stdin.write(json.dumps(request).encode() + b"\n")
        await self.child.stdin.drain()
        view = await self.pending
        self.pending = None
        return view

    async def receive(self, scope, reader, writer):
        try:
            async with asyncio.TaskGroup() as tasks:
                incoming = tasks.create_task(reader.readline())
                while line := await incoming:
                    incoming = tasks.create_task(reader.readline())
                    if line == INTERRUPT:
                        # May cross a stored receipt. No separate response.
                        continue
                    if not line.endswith(b"\n"):
                        raise DeliveryError("Truncated page")
                    if line.startswith(CONFIRM):
                        reply = await self.confirm(scope, line[:-1], incoming)
                    else:
                        reply = await self.submit(scope, line[:-1])
                    del line
                    writer.write(reply)
                    await writer.drain()
        except ConnectionError:
            pass
        except Exception:
            print("Discord submission interrupted; check scope and storage.", file=sys.stderr)
        finally:
            writer.close()


@asynccontextmanager
async def driver(binary, profile):
    environment = os.environ.copy()
    environment.pop("NOTIFY_SOCKET", None)
    child = await asyncio.create_subprocess_exec(
        binary, profile, stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.DEVNULL, limit=32 * 1024 * 1024, env=environment)
    local = Writer(child)
    try:
        async with asyncio.TaskGroup() as tasks:
            drain = tasks.create_task(local.drain())
            try:
                yield local
            finally:
                drain.cancel()
    finally:
        child.stdin.close()
        while await child.stdout.read(65536):
            pass
        await child.wait()


@contextmanager
def exclusive(root):
    # asyncio.start_unix_server replaces stale sockets. A second writer,
    # even with another profile, must not steal a running writer's names.
    root.mkdir(mode=0o700, exist_ok=True)
    fd = os.open(root, os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        info = os.fstat(fd)
        if info.st_uid != os.geteuid() or stat.S_IMODE(info.st_mode) != 0o700:
            raise DeliveryError("Private socket directory required")
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise DeliveryError("Another Discord writer is already running") from None
        yield
    finally:
        os.close(fd)


def private_file(path):
    info = path.lstat()
    if (not path.is_absolute() or not stat.S_ISREG(info.st_mode) or info.st_uid != os.geteuid()
            or stat.S_IMODE(info.st_mode) != 0o600):
        raise DeliveryError("Expected an absolute private file")


async def serve(path):
    private_file(path)
    config = json.loads(path.read_bytes())
    root = Path(os.environ["XDG_RUNTIME_DIR"]) / "lalia-discord"
    async with AsyncExitStack() as stack:
        stack.enter_context(exclusive(root))
        local = await stack.enter_async_context(driver(config["peer"], config["profile"]))
        initial = await local.request({"op": "snapshot"})
        if not initial.get("network_id") or initial["error"] or initial.get("network_read_only"):
            raise DeliveryError("The configured General writer is unavailable")
        for name, scope in config["authorizations"].items():
            if not re.fullmatch("[a-z0-9-]{1,32}", name) or not valid(scope.encode()):
                raise DeliveryError("Invalid collector settings")
            async def receive(reader, writer, grant=scope):
                await local.receive(grant, reader, writer)
            server = await asyncio.start_unix_server(receive, root / name,
                                                     limit=MAX_REQUEST)
            await stack.enter_async_context(server)
        local.ready()
        await asyncio.Future()


def ssh_command(name, host, identity):
    if not re.fullmatch("[a-z0-9-]{1,32}", name) or not re.fullmatch(
            "lalia-outbox@[a-z0-9][a-z0-9.-]*", host):
        raise DeliveryError("Invalid collector")
    private_file(identity)
    hosts = identity.with_name(name + ".known_hosts")
    private_file(hosts)
    # Only the collector's forced command may run. Do not share the user's
    # administrative SSH agent, config or existing multiplexed connections.
    return ["/usr/bin/ssh", "-F", "/dev/null", "-T", "-oBatchMode=yes",
             "-oStrictHostKeyChecking=yes", "-oIdentitiesOnly=yes", "-oIdentityAgent=none",
             "-oGlobalKnownHostsFile=none", "-oUpdateHostKeys=no", f'-oUserKnownHostsFile="{hosts}"',
            "-oConnectTimeout=30", "-oServerAliveInterval=30", "-oServerAliveCountMax=3",
            "-i", identity, host]


async def pull(path, command):
    source, sink = await asyncio.open_unix_connection(path, limit=128)
    async def copy(reader, writer):
        while data := await reader.read(65536):
            writer.write(data)
            await writer.drain()
    try:
        remote = await asyncio.create_subprocess_exec(
            *command, stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.DEVNULL, limit=MAX_REQUEST)
        try:
            async with asyncio.TaskGroup() as tasks:
                streams = [tasks.create_task(copy(remote.stdout, sink)),
                           tasks.create_task(copy(source, remote.stdin))]
                _, pending = await asyncio.wait(streams, return_when=asyncio.FIRST_COMPLETED)
                for task in pending:
                    task.cancel()
        finally:
            remote.stdin.close()
            if remote.returncode is None:
                try:
                    remote.terminate()
                except ProcessLookupError:
                    pass
            # A disconnect while a large page is in flight can leave
            # stdout paused at the stream limit, blocking wait().
            while await remote.stdout.read(65536):
                pass
            await remote.wait()
    finally:
        sink.close()
    raise DeliveryError("Collector connection closed")


def launch(args, runtime):
    match args:
        case ["serve", config]:
            return serve, (Path(config),)
        case ["pull", name, host, identity]:
            command = ssh_command(name, host, Path(identity))
            return pull, (runtime / "lalia-discord" / name, command)
        case _:
            sys.exit("usage: writer.py serve CONFIG | pull NAME lalia-outbox@HOST IDENTITY_FILE")


if __name__ == "__main__":
    os.umask(0o077)
    try:
        run, arguments = launch(sys.argv[1:], Path(os.environ["XDG_RUNTIME_DIR"]))
        asyncio.run(run(*arguments))
    except KeyboardInterrupt:
        pass
    except DeliveryError as error:
        sys.exit(str(error))
    except Exception:
        sys.exit("Discord writer stopped. Check the local profile and collector services.")
