#!/usr/bin/env python3
"""Exercise an actual TLS relay in tool/linux-loopback's private namespace."""

from contextlib import contextmanager
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import threading


def certificate(root):
    def openssl(*args):
        subprocess.run(["openssl", *args], cwd=root, check=True)

    key = ["-nodes", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256"]
    openssl("req", "-new", "-x509", *key, "-subj", "/CN=Local relay root",
            "-keyout", "ca.key", "-out", "ca.pem", "-days", "1",
            "-addext", "basicConstraints=critical,CA:TRUE")
    openssl("x509", "-in", "ca.pem", "-outform", "DER", "-out", "ca.der")
    openssl("req", "-new", *key, "-subj", "/CN=Local relay",
            "-keyout", "default.key", "-out", "relay.csr",
            "-addext", "subjectAltName=IP:127.0.0.1")
    openssl("x509", "-req", "-in", "relay.csr", "-CA", "ca.pem",
            "-CAkey", "ca.key", "-CAcreateserial", "-days", "1",
            "-copy_extensions", "copy", "-out", "default.crt")


@contextmanager
def serve(root, binary, port):
    config = f"relay-{port}.toml"
    (root / config).write_text(f"""
http_bind_addr = "127.0.0.1:0"
enable_metrics = false
enable_quic_addr_discovery = false
relay_urls = ["https://127.0.0.1:{port}/"]
[tls]
https_bind_addr = "127.0.0.1:{port}"
cert_mode = "Manual"
cert_dir = "."
""")
    with subprocess.Popen([binary, "-c", config], cwd=root,
                          env={**os.environ, "RUST_LOG": "info"},
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                          text=True) as relay:
        try:
            for line in relay.stdout:
                if "HTTPS/WSS" in line and "serving on" in line:
                    break
                print(line, end="", file=sys.stderr)
            else:
                sys.exit("Relay stopped before listening")
            def discard():
                for _ in relay.stdout:
                    pass

            drain = threading.Thread(target=discard)
            drain.start()
            yield
        finally:
            relay.terminate()
            relay.wait()
        drain.join()


def check(root, binary, release):
    if subprocess.check_output([binary, "--version"], text=True).strip() != "iroh-relay 1.7.0":
        sys.exit("Expected iroh-relay 1.7.0")
    certificate(root)
    flags = []
    if release:
        if not os.environ.get("LALIA_PEER"):
            sys.exit("Set LALIA_PEER to the installed driver")
        flags = ["--release", "--target-dir", Path(os.environ["CARGO_TARGET_DIR"]) / "checks"]
    cargo = ["cargo", "test", "--frozen", *flags, "-p", "lalia"]
    build = subprocess.check_output(
        [*cargo, "--bin", "lalia-peer", "--no-run", "--message-format=json-render-diagnostics"],
        text=True)
    driver, = (item["executable"] for item in map(json.loads, build.splitlines())
               if item["reason"] == "compiler-artifact" and item["profile"]["test"]
               and item["target"]["name"] == "lalia-peer")
    with serve(root, binary, 48443), serve(root, binary, 48444):
        run = subprocess.run(
            [*cargo, "--test", "network_peers", "--", "--ignored", "--exact",
             "pairing::live_member_relay", "pairing::asymmetric_member_relays",
             "pairing::managed_member_relays"],
            env={**os.environ, "LALIA_TEST_RELAY_CA": str(root / "ca.der"),
                 "LALIA_TEST_RELAY_DRIVER": driver},
            stdout=subprocess.PIPE, text=True)
        print(run.stdout, end="")
        run.check_returncode()
        if "test result: ok. 3 passed;" not in run.stdout:
            sys.exit("Missing successful relay check")


if __name__ == "__main__":
    if (len(sys.argv) < 2 or sys.argv[2:] not in ([], ["--release"]) or
            {name for _, name in socket.if_nameindex()} != {"lo"}):
        sys.exit("Usage: tool/linux-loopback python3 tool/test-member-relay.py /path/to/iroh-relay [--release]")
    with tempfile.TemporaryDirectory() as directory:
        check(Path(directory).resolve(), Path(sys.argv[1]).resolve(strict=True), len(sys.argv) == 3)
