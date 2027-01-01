"""Test the real host service, including unavailable and revoked approvals."""
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from secrets import token_hex
import ssl
import subprocess
import threading


def command(*args, fails=False):
    result = subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    assert token not in result.stdout and wrong not in result.stdout
    if (result.returncode != 0) != fails:
        raise AssertionError((args, result.returncode, result.stdout))
    return result.stdout.strip()


class Authority(BaseHTTPRequestHandler):
    answer = "allow"
    seen = 0

    def log_message(self, *_):
        pass

    def do_POST(self):
        endpoint = self.headers["X-Iroh-Endpoint-Id"]
        assert self.path == "/relay-auth"
        Authority.seen += 1
        if self.headers["Authorization"] != f"Bearer {token}" or self.answer == "down":
            self.send_error(503)
            return
        allow = endpoint == member and self.answer == "allow"
        body = b"true" if allow else b"false"
        self.send_response(200 if allow else 403)
        self.send_header("X-Lalia-Endpoint", endpoint)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def credential(value):
    file = Path("/etc/iroh-relay.env")
    file.touch(mode=0o600)
    file.write_text(f"IROH_RELAY_HTTP_BEARER_TOKEN={value}\n")


def play(name, artifact="/forward", digest=None, fails=False):
    revision = digest or sha256(Path(artifact).read_bytes()).hexdigest()
    output = command("ansible-playbook", "-i", "/run/hosts", "--limit", "relay1.wilk.dev",
                     f"{name}.yml", "-e", f"forward_binary={artifact}",
                     "-e", f"forward_sha256={revision}", fails=fails)
    print(name, revision, output.splitlines()[-1], flush=True)
    if fails and digest is None:
        print(output[output.rfind('"stderr"'):][:400], flush=True)
    return output


token, wrong = token_hex(32), token_hex(32)
Path("/run/hosts").write_text("[relays]\nrelay1.wilk.dev ansible_connection=local\n"
                              "relay2.wilk.dev ansible_connection=local\n")
ca = "/usr/local/share/ca-certificates/test.crt"
command("openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
        "-nodes", "-subj", "/CN=Trial CA", "-keyout", "/run/ca.key", "-out", ca, "-days", "1",
        "-addext", "basicConstraints=critical,CA:TRUE", "-addext", "keyUsage=critical,keyCertSign")
command("openssl", "req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes",
        "-subj", "/CN=Trial", "-keyout", "/run/site.key", "-out", "/run/site.csr",
        "-addext", "subjectAltName=DNS:auth.wilk.dev")
command("openssl", "x509", "-req", "-in", "/run/site.csr", "-CA", ca, "-CAkey", "/run/ca.key",
        "-set_serial", "2", "-days", "1", "-copy_extensions", "copy", "-out", "/run/site.pem")
command("update-ca-certificates")
tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
tls.load_cert_chain("/run/site.pem", "/run/site.key")
authority = HTTPServer(("127.0.0.1", 443), Authority)
authority.socket = tls.wrap_socket(authority.socket, server_side=True)
threading.Thread(target=authority.serve_forever, daemon=True).start()
member = command("/forward", "--create-key", "/run/member")
key = Path("/etc/lalia-forward/host.key")
service = "lalia-forward.service"
try:
    credential(wrong)
    play("install", digest="0" * 64, fails=True)
    assert not key.exists()
    rejected = play("install", fails=True)
    assert '"stderr": "Forwarder admission error' in rejected
    assert Authority.seen >= 2
    credential(token)
    play("install")
    assert key.stat().st_size == 32 and key.stat().st_mode & 0o777 == 0o600
    assert Path("/var/lib/lalia-forward").stat().st_mode & 0o777 == 0o700
    public = command("/forward", "--id", key)
    assert "changed=0" in play("install")
    probe = ["/forward", "--check", public, "/run/member"]
    command(*probe)
    Authority.answer = "down"
    command("systemctl", "restart", service)
    command(*probe)
    Authority.answer = "revoke"
    command(*probe, fails=True)
    Authority.answer = "down"
    command("systemctl", "restart", service)
    command(*probe, fails=True)
    Authority.answer = "allow"
    update = Path("/run/update")
    update.write_bytes(Path("/forward").read_bytes() + b"\0")
    play("install", update)
    play("back", update)
    assert command("/forward", "--id", key) == public
    command(*probe)
    play("back")
    command("systemctl", "is-active", "--quiet", service, fails=True)
    assert command("/forward", "--id", key) == public
    Path("/results/passed").touch()
    print("Verified refusal, wrong token, both families, cache, revocation, update and both rollbacks.")
finally:
    print(command("journalctl", "--quiet", "-u", service, "-o", "cat"))
