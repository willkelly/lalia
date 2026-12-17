#!/usr/bin/env python3
"""Run Bombadil against the local, semantics-enabled Flutter web build."""

import argparse
import functools
import http.server
import json
import os
import pathlib
import signal
import subprocess
import sys
import tempfile
import threading


def run(command, *, cwd=None, interrupt=signal.SIGTERM):
    # Flutter and Bombadil both spawn children. Interrupt the whole group.
    with subprocess.Popen(command, cwd=cwd, start_new_session=True) as child:
        try:
            return child.wait()
        finally:
            if child.returncode is None:
                os.killpg(child.pid, interrupt)


def terminate(signum, frame):
    sys.exit(128 + signum)


class Origin(http.server.SimpleHTTPRequestHandler):
    """Serves the build, and is the browser's proxy for every other host.

    Chromium never sends a loopback request through a proxy, so whatever
    arrives here in a proxy's form is the page asking for something that
    is not its own. Only loopback is reachable, where such a request
    would otherwise fail without a trace.
    """

    elsewhere = []

    def refuse(self):
        self.elsewhere.append(self.path)
        self.send_error(403)

    do_CONNECT = refuse

    def send_head(self):
        return super().send_head() if self.path.startswith("/") else self.refuse()


def completed(bombadil, trace, network):
    # In 0.8.1 a pending `eventually` is not a violation at the end of a
    # finite trace. Require evidence from the last observed state, including
    # both alternating recoveries. A final interrupted action has no state.
    last = {}
    with subprocess.Popen([bombadil, "trace", "--json", trace], stdout=subprocess.PIPE) as reader:
        for line in reader.stdout:
            record = json.loads(line)
            if "metadata" in record:
                last = {s["name"]: s["value"] for s in record["metadata"]["snapshots"]}
        if reader.wait():
            return False
    probe = last.get("probe", {})
    if network:
        # Trip 1 is channel creation, then General and the new channel.
        trips = probe.get("trips", 0)
        print("Network trips:", trips, "last stage:", probe.get("stage"),
              "pending send:", probe.get("sending"))
        if trips >= 3:
            return True
    else:
        health = last.get("health", {})
        checks = health.get("checks", 0)
        print("Chat:", probe.get("step"), "draft round trips:", checks,
              "last step:", health.get("check"), "pending send:", health.get("routing"))
        if probe.get("step") == "done" and checks >= 2:
            return True
    print(f"Incomplete browser walk in {trace}:", probe, last.get("health", {}), file=sys.stderr)
    return False


def browse(web, ux, args, network):
    parser = argparse.ArgumentParser(add_help=False, allow_abbrev=False)
    parser.add_argument("--reproduce")
    parser.add_argument("--output-path")
    options, _ = parser.parse_known_args(args)
    bombadil = ux / "node_modules/.bin/bombadil"
    # A replay ends at the last recorded action. Bombadil rejects the
    # exploration time limit and first-violation flag in this mode.
    exploration = []
    if not options.reproduce:
        exploration = ["--exit-on-violation", "--time-limit", "1m" if network else "3m"]
        trace = options.output_path
        if not trace:
            trace = pathlib.Path(tempfile.mkdtemp(prefix="bombadil-")) / "trace.bin"
            exploration.extend(["--output-path", trace])
    properties = ux / ("network.ts" if network else "chat.ts")
    handler = functools.partial(Origin, directory=web)
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        origin = f"http://127.0.0.1:{server.server_port}/"
        # Bombadil reads these too, and must reach the browser directly.
        os.environ.update(
            http_proxy=origin, https_proxy=origin, no_proxy="127.0.0.1",
            # Chromium in a user namespace can reach the host bus socket
            # but abort on disconnect. Keep this offline walk off both buses.
            DBUS_SYSTEM_BUS_ADDRESS="unix:path=/dev/null",
            DBUS_SESSION_BUS_ADDRESS="unix:path=/dev/null",
        )
        try:
            # Bombadil handles SIGINT by closing Chrome (which runs in a
            # separate process group) and finishing the trace.
            status = run([
                bombadil, "browser", "test",
                "--headless", *exploration, origin, properties, *args,
            ], interrupt=signal.SIGINT)
        finally:
            server.shutdown()
    if Origin.elsewhere:
        hosts = sorted(set(Origin.elsewhere))
        print("The page asked other hosts for:", *hosts, sep="\n  ")
    if status or Origin.elsewhere:
        return status or 1
    return 0 if options.reproduce or completed(bombadil, trace, network) else 1


def main():
    signal.signal(signal.SIGTERM, terminate)
    ux = pathlib.Path(__file__).resolve().parent
    args = sys.argv[1:]
    network = args[:1] == ["--network"]
    if network:
        args.pop(0)
    app = ux.parent / "app"
    flutter = [
        os.environ.get("FLUTTER", "flutter"), "--no-version-check", "--suppress-analytics",
    ]
    # Never leave the scripted network in the ordinary web output.
    web = app / ("build/browser-network" if network else "build/web")
    target = ["--target", "tool/browser_network.dart", "--output", web] if network else []
    os.environ["LALIA_WEB"] = str(web)
    sdk = json.loads(subprocess.check_output([*flutter, "--version", "--machine"]))
    if sdk["flutterVersion"] != "3.41.4":
        sys.exit(f"Expected Flutter 3.41.4, got {sdk['flutterVersion']}")
    for directory, command in [
        (ux, ["npm", "ci", "--offline", "--ignore-scripts", "--no-audit", "--no-fund"]),
        (app, [*flutter, "pub", "get", "--offline", "--enforce-lockfile"]),
        (app, [
            # As anyone would build it: the app itself must keep the page
            # to its own origin, not a flag given here.
            *flutter, "build", "web", "--no-pub", "--no-wasm-dry-run",
            "--dart-define=LALIA_SEMANTICS=true",
            *target,
        ]),
        (app, [*flutter, "test", "--no-pub", "test/fonts_test.dart"]),
    ]:
        status = run(command, cwd=directory)
        if status:
            return status
    return browse(web, ux, args, network)


if __name__ == "__main__":
    sys.exit(main())
