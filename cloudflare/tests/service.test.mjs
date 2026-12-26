// The way into the service, one rule at a time. What people do with it is in
// history.test.mjs.
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import { Response } from "miniflare";
import { bridge, founder } from "../founder.mjs";
import { network } from "../limit.mjs";
import { app, devices, logged, origin, service, settings, signIn } from "./runtime.mjs";

const discord = request => request.url.endsWith("/token") ? Response.json({ access_token: "token-of-discord" })
  : request.url.endsWith("/@me") ? Response.json({ id: settings.FOUNDER_DISCORD_ID, username: "founder" })
    : new Response(null, { status: 404 });
const running = [];
function start(options) {
  const folder = mkdtempSync(join(tmpdir(), "service-"));
  const mf = service(folder, discord, options);
  running.push([mf, folder]);
  return app(mf);
}
after(async () => {
  for (const [mf, folder] of running) {
    await mf.dispose();
    rmSync(folder, { recursive: true });
  }
});

test("a sign-in starts only with what the app sends", async () => {
  const own = start();
  const good = new URLSearchParams(own.start().link.split("?")[1]);
  const begun = await own.get(`/join?${good}`);
  assert.equal(begun.status, 302);
  // Without this, a link from somebody else could sign a person in unasked.
  assert.equal(new URL(begun.headers.get("Location")).searchParams.get("prompt"), "consent");
  for (const [key, value] of [["port", "80"], ["port", "65536"], ["port", "41234@example.org"], ["port", ""],
    ["state", "short"], ["state", `${"x".repeat(42)}.`], ["challenge", ""], ["challenge", `${"x".repeat(43)}\r\n`]]) {
    const bad = new URLSearchParams(good);
    bad.set(key, value);
    const reply = await own.get(`/join?${bad}`);
    assert.equal(reply.status, 400, `${key} ${value}`);
    assert.equal(reply.headers.get("Set-Cookie"), null);
  }
});

test("one login lets in one device, even if two ask at once", async () => {
  const own = start();
  const { code, secret, member } = await signIn(own);
  const replies = await Promise.all([1, 2, 3].map(d =>
    own.post("/network/join", { code, secret, request: devices.join(d, member, "founder") })));
  assert.deepEqual(replies.map(({ body }) => body.refused ?? "in").sort(), ["expired", "expired", "in"]);
  const listed = await Promise.all([1, 2, 3].map(async d => (await own.relay(devices.id(d))).status));
  assert.deepEqual(listed.sort(), [200, 403, 403]);
  assert.equal((await own.post("/network/join", { code, secret, request: "AAAA" })).body.refused, "wrong");
});

test("only the app may ask, and only in the one form", async () => {
  const own = start();
  const { code, secret } = await signIn(own);
  for (const headers of [{ Origin: origin }, { Origin: "https://example.org" }, { Cookie: "a=b" }]) {
    assert.equal((await own.post("/network/ask", { code, secret }, headers)).status, 403);
  }
  assert.equal((await own.post("/network/ask", { code, secret }, { "Content-Type": "text/plain" })).status, 400);
  for (const body of [null, 1, [], {}, { code }, { code: [code], secret: "x" }, { code: `${code}x`, secret }]) {
    assert.deepEqual(await own.post("/network/ask", body), { status: 400, body: { error: "invalid_request" } });
  }
  for (const request of [undefined, 1, "%", "a".repeat(400_000)]) {
    assert.equal((await own.post("/network/join", { code, secret, request })).status, 400);
  }
  // Base64, but not a request.
  for (const kind of ["join", "change", "read"]) {
    for (const request of ["", "AAAA", "/////w=="]) {
      const { status, body } = await own.post(`/network/${kind}`, { code, secret, request });
      assert.equal(status, 200);
      assert.ok(body.refused, `${kind} ${request}`);
      assert.equal(body.roster, undefined);
    }
  }
  assert.equal((await own.post("/network/listed", { code, secret })).status, 404);
  assert.equal((await own.get("/account")).status, 404);
  assert.equal((await own.post("/network/ask", { code, secret })).body.account, "founder");
});

test("the relays need their token, and always name the device that they ask for", async () => {
  const own = start();
  const { code, secret, member } = await signIn(own);
  await own.post("/network/join", { code, secret, request: devices.join(0, member, "founder") });
  const id = devices.id(0);
  assert.equal((await own.relay(id)).status, 200);
  for (const [device, token] of [[id, "0".repeat(64)], [id, ""], [id.toUpperCase()], [id.slice(1)], [`${id}0`]]) {
    const reply = await own.relay(device, token);
    assert.equal(reply.status, 403);
    assert.equal(reply.headers.get("X-Lalia-Endpoint"), null, "a relay would forget the device");
  }
});

test("every page names the licence, the source and the parts by others", async () => {
  const own = start({ bindings: { SOURCE_COMMIT: "c".repeat(40) } });
  for (const path of ["/", "/join"]) {
    const text = await (await own.get(path)).text();
    assert.match(text, /Affero[\s\S]*href="https:\/\/github.com\/willkelly\/lalia"[\s\S]*c{40}/);
  }
  const notices = await (await own.get("/notices")).text();
  for (const part of ["curve25519-dalek", "minicbor", "Rust"]) assert.ok(notices.includes(part), part);
  assert.doesNotMatch(await (await start().get("/")).text(), /built from/);
});

test("each address has a limit, and the relays have none", async () => {
  const own = start({ limit: 2 });
  assert.equal((await own.get("/")).status, 200);
  assert.equal((await own.get("/")).status, 200);
  const page = await own.get("/join");
  assert.equal(page.status, 429);
  assert.match(await page.text(), /Wait a moment/);
  assert.deepEqual(await own.post("/network/ask", {}), { status: 429, body: { error: "rate_limited" } });
  assert.equal((await own.relay(devices.id(0))).status, 503);
  assert.equal(network("192.0.2.7"), "192.0.2.7");
  assert.equal(network("2001:db8:1:2:3::4"), "2001:db8:1:2");
  assert.equal(network("2001:db8::4"), "2001:db8:0:0");
  assert.equal(network("::ffff:192.0.2.7"), "::ffff:c000:207");
  assert.equal(network(null), "null");
});

test("a wrong key or a wrong network makes no roster", async () => {
  const other = `${settings.ROSTER_SIGNING_KEY.slice(0, -2)}01`;
  for (const ROSTER_SIGNING_KEY of [other, "00"]) {
    const own = start({ bindings: { ROSTER_SIGNING_KEY } });
    const { code, secret, member } = await signIn(own);
    const reply = await own.post("/network/join", { code, secret, request: devices.join(0, member, "founder") });
    assert.deepEqual(reply, { status: 503, body: { error: "unavailable" } });
    assert.equal((await own.relay(devices.id(0))).status, 503);
  }
});

test("the holder of the key lets one bridge in and removes it, and hears a sentence each time", async () => {
  const rules = new WebAssembly.Module(readFileSync("rules.wasm"));
  const own = start();
  const keys = { network: settings.NETWORK_ID, signer: settings.SIGNER, secrets: settings };
  const said = [];
  const live = async (what, request) => (await own.post(`/network/${what}`, { request })).body;
  const says = async (work, line, words, post = live) => {
    const from = said.length;
    assert.equal(await bridge(line, keys, rules, post, text => said.push(text)), work);
    assert.match(said.slice(from).join("\n"), words);
  };
  const [one, other] = [20, 21].map(devices.bridgeLine);
  await says(false, one, /^There is no network yet\. Sign in with Lalia first\.$/);
  const { code, secret, member } = await signIn(own);
  await own.post("/network/join", { code, secret, request: devices.join(0, member, "founder") });
  // The service before this command knows neither change.
  const answers = refused => async (what, request) => what === "read" ? live(what, request) : { refused };
  const older = /^The service is older than this command\. Deploy it first\. Nothing was changed\.$/;
  await says(false, one, older, answers("wrong"));
  await says(false, undefined, /^There is no bridge\. Nothing was changed\.$/);
  await says(false, one.replace(/.$/, last => last === "0" ? "1" : "0"), /^This is not the whole line/);
  await says(false, one.slice(0, -9), /^This is not the whole line/);
  // The answer of the first try is lost.
  await assert.rejects(bridge(one, keys, rules, async (what, request) => {
    const reply = await live(what, request);
    if (what === "change") throw new Error("lost");
    return reply;
  }, text => said.push(text)), /lost/);
  await says(true, one, /^This bridge is in already\. Its answer again:\nnetwork-[0-9a-f]{128}-[0-9a-f]{8}$/);
  await says(false, other, /^A bridge was here before\. Letting in a new one isn't built yet/);
  await says(false, undefined, older, answers("not_allowed"));
  await says(false, undefined, /^The network changed at the same moment\. Nothing was changed by this\. Run it again\.$/, answers("stale"));
  await founder(undefined, keys, rules, live, text => said.push(text));
  assert.match(said.at(-1), /^The bridge: \S+  active$/);
  await says(true, undefined, /^The bridge is removed\. Its messages stay in Lalia\. It can't come back\.$/);
  await says(true, undefined, /^The bridge is removed already\.$/);
  await says(false, one, /^This bridge was removed\. It can't come back\. Nothing was changed\.$/);
  await says(false, other, /^A bridge was here before/);
  await founder(undefined, keys, rules, live, text => said.push(text));
  assert.match(said.at(-1), /^The bridge: \S+  removed$/);
  for (const secret of [settings.ROSTER_SIGNING_KEY, settings.ROSTER_SIGNING_KEY.slice(-64), settings.MEMBER_KEY]) {
    assert.ok(!said.join("\n").includes(secret), "a key was printed");
  }
});

test("the service logs no request, only that it could not answer", () => {
  assert.ok(logged.every(line => line === "The service could not answer"), logged.join("\n"));
});
