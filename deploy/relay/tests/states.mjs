// Runs in the third container: the service at auth.wilk.dev on Cloudflare's own
// runtime, and the person who sets the relays up with setup.mjs.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { chmodSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:https";
import { Response } from "../../../cloudflare/node_modules/miniflare/dist/src/index.js";
import { checkValue, make, readRelay } from "../../../cloudflare/keys.mjs";
import { app, devices, origin, service, settings, signIn } from "../../../cloudflare/tests/runtime.mjs";

const hosts = ["relay1.wilk.dev", "relay2.wilk.dev"];
const log = line => console.log(line);
function run(command, args) {
  return new Promise(done => {
    const child = spawn(command, args, { stdio: ["ignore", "pipe", "pipe"] });
    let said = "";
    for (const stream of [child.stdout, child.stderr]) stream.on("data", data => { said += data; });
    child.on("close", status => done({ status, said }));
  });
}
const ssh = async (host, script) => {
  const { status, said } = await run("ssh", [host, script]);
  assert.equal(status, 0, `${host}: ${script}\n${said}`);
  return said.trim();
};

// A made-up `pass`, which keeps plain files.
mkdirSync("/own/bin", { recursive: true });
mkdirSync("/own/store/lalia", { recursive: true });
mkdirSync("/own/runtime", { mode: 0o700 });
writeFileSync("/own/bin/pass", `#!/bin/sh
for last; do :; done
case "$1" in insert) cat > "/own/store/$last.gpg" ;; show) cat "/own/store/$last.gpg" ;; esac
`);
chmodSync("/own/bin/pass", 0o700);
// After as many calls as /own/cut says, every connection to a relay is lost.
for (const name of ["ssh", "sftp", "scp"]) {
  writeFileSync(`/own/bin/${name}`, `#!/bin/sh
if [ -e /own/cut ]; then
    left=$(cat /own/cut)
    [ "$left" -gt 0 ] || { echo "synthetic: the connection was closed" >&2; exit 255; }
    echo $((left - 1)) > /own/cut
fi
exec /usr/bin/${name} "$@"
`);
  chmodSync(`/own/bin/${name}`, 0o700);
}
process.env.PATH = `/own/bin:${process.env.PATH}`;
process.env.PASSWORD_STORE_DIR = "/own/store";
process.env.XDG_RUNTIME_DIR = "/own/runtime";
process.env.NODE_EXTRA_CA_CERTS = "/test/ca.pem";
mkdirSync("/root/.ssh", { recursive: true });
writeFileSync("/root/.ssh/id_ed25519", readFileSync("/test/ssh"), { mode: 0o600 });
writeFileSync("/root/.ssh/config", "Host *.wilk.dev\n  User root\n  StrictHostKeyChecking accept-new\n  LogLevel ERROR\n");

const discord = request => request.url.endsWith("/token") ? Response.json({ access_token: "token-of-discord" })
  : request.url.endsWith("/@me") ? Response.json({ id: settings.FOUNDER_DISCORD_ID, username: "founder" })
    : Response.json({ roles: [settings.DISCORD_ROLE_ID] });
let live = null;
const front = createServer({ key: readFileSync("/test/leaf.key"), cert: readFileSync("/test/leaf.pem") }, async (request, response) => {
  if (!live) return request.socket.destroy();
  const parts = [];
  for await (const part of request) parts.push(part);
  const { host, connection, "content-length": length, "transfer-encoding": coding, ...headers } = request.headers;
  const reply = await live(request, headers, Buffer.concat(parts)).catch(error => log(`the service failed: ${error.cause?.code ?? error}`));
  if (!reply) return request.socket.destroy();
  response.writeHead(reply.status, Object.fromEntries(reply.headers)).end(Buffer.from(await reply.arrayBuffer()));
});
await new Promise(done => front.listen(443, done));

assert.ok(await make(() => {}, true, () => Response.json({}, { status: 404 })));
const token = readRelay();
const mf = service("/own/service", discord, { bindings: { RELAY_TOKEN_SHA256: checkValue(token) } });
const oldService = async () => new Response("not found", { status: 404 });
const newService = (request, headers, body) =>
  mf.dispatchFetch(origin + request.url, { method: request.method, headers, body: body.length ? body : undefined, redirect: "manual" });

// The connection closes in the middle of an answer. That it closes before one
// is `live = null`.
const broken = async () => ({ status: 403, headers: [["Content-Length", "5"], ["X-Lalia-Endpoint", "0"]],
  arrayBuffer: async () => { setTimeout(() => front.closeAllConnections(), 50); return Buffer.from("fa"); } });

const seed = device => Buffer.alloc(32, device + 1).toString("hex");
async function asks(host, device) {
  const { status, said } = await run("/relay_probe", [`https://${host}`, "--root", "/test/ca.der", "--seed", seed(device)]);
  assert.equal(status, 0, `${host}: ${said}`);
  const [answer, id] = said.trim().split(" ");
  assert.equal(id, devices.id(device));
  return answer;
}
const all = async (...asked) => (await Promise.all(hosts.map(host => Promise.all(asked.map(d => asks(host, d)))))).map(a => a.join(" "));
const binary = "/iroh-relay";
const sha256 = createHash("sha256").update(readFileSync(binary)).digest("hex");
async function setup(host, ...args) {
  const done = await run("node", ["../deploy/relay/setup.mjs", host, ...args.length && args[0] === "--back" ? [] : ["--binary", binary, "--sha256", sha256], ...args]);
  assert.ok(!done.said.includes(token), "the token is shown");
  assert.deepEqual(readdirSync("/own/runtime"), [], "a file with the token is left");
  return done;
}

// What runs on both today: the same relay with a fixed list. Device 9 is on it.
const files = "/usr/local/bin/iroh-relay /etc/iroh-relay.toml /etc/systemd/system/iroh-relay.service";
const state = host => ssh(host, `sha256sum ${files}; ls /etc/iroh-relay.env /etc/iroh-relay.applied 2>&1; systemctl is-active iroh-relay`);
const before = {};
for (const host of hosts) {
  const toml = readFileSync("../deploy/relay/templates/relay.toml.j2", "utf8").replace("{{ inventory_hostname }}", host)
    .replace(/access.http.url.*/, `access.allowlist = ["${devices.id(9)}"]`).replace(/\{\{.*\}\}/, "true");
  const unit = `[Service]
DynamicUser=yes
LoadCredential=fullchain.pem:/etc/letsencrypt/live/${host}/fullchain.pem
LoadCredential=privkey.pem:/etc/letsencrypt/live/${host}/privkey.pem
LoadCredential=relay.toml:/etc/iroh-relay.toml
ExecStart=/usr/local/bin/iroh-relay --config-path %d/relay.toml
AmbientCapabilities=CAP_NET_BIND_SERVICE
[Install]
WantedBy=multi-user.target
`;
  writeFileSync("/own/toml", toml);
  writeFileSync("/own/unit", unit);
  const ready = await run("ssh", ["-o", "ConnectionAttempts=30", host, "systemctl is-system-running --wait"]);
  log(`${host}: ${ready.said.trim()}`);
  for (const [from, to] of [[binary, "/usr/local/bin/iroh-relay"], ["/own/toml", "/etc/iroh-relay.toml"], ["/own/unit", "/etc/systemd/system/iroh-relay.service"]]) {
    assert.equal((await run("scp", [from, `${host}:${to}`])).status, 0);
  }
  // Another binary than the one to come.
  await ssh(host, "chmod 755 /usr/local/bin/iroh-relay; echo old >> /usr/local/bin/iroh-relay; systemctl daemon-reload; systemctl enable --now iroh-relay");
  before[host] = await state(host);
}
assert.deepEqual(await all(9, 0), ["allowed denied", "allowed denied"]);
log("ok: the old relays let in their list");

// The connection to the service closes: a clear sentence, and nothing changed.
async function closes(host, was) {
  const service = live;
  for (const way of [null, broken]) {
    live = way;
    for (const args of [["--check"], []]) {
      const { status, said } = await setup(host, ...args);
      assert.equal(status, 1);
      assert.match(said.trim(), /^https:\S+ does not answer \(\w+\)\. Nothing was changed\. Run the same command again\.$/);
    }
  }
  live = service;
  assert.equal(await state(host), was);
}

live = oldService;
await closes(hosts[0], before[hosts[0]]);
const early = await setup(hosts[0], "--check");
assert.equal(early.status, 1);
assert.match(early.said, /does not know this token \(answer 404\)[\s\S]*Nothing was changed/);
log("ok: no relay before the service, and a closed connection changes nothing");

live = newService;
await closes(hosts[0], before[hosts[0]]);
log("ok: nor does one after the service knows the token");
const checked = await setup(hosts[0], "--check");
assert.equal(checked.status, 0, checked.said);
for (const host of hosts) assert.equal(await state(host), before[host]);
const first = await setup(hosts[0]);
assert.equal(first.status, 0, first.said);
assert.match(first.said, /has no network yet/);
assert.deepEqual(await all(9, 0), ["denied denied", "allowed denied"]);
log("ok: relay1 is new and nobody has signed in; relay2 is as before");

const own = app(mf);
const { code, secret, member } = await signIn(own);
const joined = await own.post("/network/join", { code, secret, request: devices.join(0, member, "founder") });
assert.equal(joined.body.refused, undefined);
assert.deepEqual(await all(9, 0), ["denied allowed", "allowed denied"]);
log("ok: relay1 lets in the founder's device and nobody else");

const back = await setup(hosts[0], "--back");
assert.equal(back.status, 0, back.said);
assert.equal(await state(hosts[0]), before[hosts[0]]);
assert.equal(await asks(hosts[0], 9), "allowed");
log("ok: relay1 is back at what ran before, to the byte");

// The connection to the relay is lost at every fifth call. From there both ways
// lead to a whole state.
let cuts = 0;
for (let after = 1, whole = false; !whole; after += 5) {
  writeFileSync("/own/cut", `${after}`);
  const { status, said } = await setup(hosts[0]);
  whole = readFileSync("/own/cut", "utf8").trim() !== "0" || status === 0;
  rmSync("/own/cut");
  if (whole) assert.equal(status, 0, said);
  else {
    cuts++;
    assert.equal(status, 1);
    assert.match(said, /relay1\.wilk\.dev is not finished, see above\. Run the same command again, or bring back/);
    if (cuts % 2) {
      const again = await setup(hosts[0]);
      assert.equal(again.status, 0, `after ${after} calls\n${again.said}`);
      assert.deepEqual([await asks(hosts[0], 9), await asks(hosts[0], 0)], ["denied", "allowed"]);
    }
  }
  const home = await setup(hosts[0], "--back");
  assert.equal(home.status, 0, `after ${after} calls\n${home.said}`);
  assert.equal(await state(hosts[0]), before[hosts[0]], `after ${after} calls`);
}
log(`ok: the connection to relay1 was lost at ${cuts} places, and it could go on or back from each`);

for (const host of hosts) {
  if (host === hosts[1]) {
    await closes(host, before[host]);
    assert.deepEqual(await all(9, 0), ["denied allowed", "allowed denied"]);
    log("ok: a closed connection between relay1 and relay2 leaves both as they are");
  }
  const { status, said } = await setup(host);
  assert.equal(status, 0, said);
  assert.match(said, /has a network/);
}
assert.deepEqual(await all(9, 0), ["denied allowed", "denied allowed"]);
const again = await setup(hosts[0]);
assert.match(again.said, /relay1.wilk.dev +: ok=\d+ +changed=0 /, again.said);
await setup(hosts[1], "--back");
assert.equal(await state(hosts[1]), before[hosts[1]], "a second run keeps what the first one kept");
assert.equal((await setup(hosts[1])).status, 0);
log("ok: both let in the founder's device and nobody else, and a second run changes nothing");

live = null;
assert.deepEqual(await all(9, 0), ["denied allowed", "denied allowed"]);
log("ok: without the service they let in whom they know");
front.close();
await mf.dispose();
process.exit(0);
