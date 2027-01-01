// The download page: who gets in, and that what comes out is the file.
import assert from "node:assert/strict";
import { hash, randomBytes } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";
import fc from "fast-check";
import { Response } from "miniflare";
import { publish } from "../publish.mjs";
import { app, devices, origin, service, settings, signIn } from "./runtime.mjs";

// What Discord says about whoever signs in next.
let who = { id: "2000", roles: [settings.DISCORD_ROLE_ID] };
const discord = request => request.url.endsWith("/token") ? Response.json(who ? { access_token: "token-of-discord" } : {})
  : request.url.endsWith("/@me") ? Response.json({ id: who.id, username: "somebody" })
    : who.roles ? Response.json({ roles: who.roles }) : new Response(null, { status: 404 });
const folder = mkdtempSync(join(tmpdir(), "service-"));
const mf = service(folder, discord);
const own = app(mf);
// Nobody but the founder comes into a network that has no roster yet.
before(async () => {
  who = { id: settings.FOUNDER_DISCORD_ID };
  const { code, secret, member: founder } = await signIn(own);
  const { body } = await own.post("/network/join", { code, secret, request: devices.join(0, founder, "founder") });
  assert.ok(body.roster);
});
after(async () => {
  await mf.dispose();
  rmSync(folder, { recursive: true });
});

const body = randomBytes(5000);
const sha256 = hash("sha256", body);
const path = `/download/${sha256}/Lalia-Windows-0.0.4.zip`;
const pair = reply => reply.headers.getSetCookie().map(c => c.split(";")[0]);

async function begin() {
  const begun = await own.get("/download/sign-in");
  assert.equal(begun.status, 302);
  return { cookie: pair(begun)[0], state: new URL(begun.headers.get("Location")).searchParams.get("state") };
}
const back = (query, cookie) => own.get(`/api/auth/callback/discord?${new URLSearchParams(query)}`, cookie);
async function enter(person) {
  who = person;
  const { cookie, state } = await begin();
  return back({ code: "code-of-discord", state }, cookie);
}
const member = { id: "2000", roles: ["1", settings.DISCORD_ROLE_ID] };
const passOf = reply => pair(reply).find(c => c.startsWith("__Host-lalia-download="));

test("only the role or the founder gets in, and the way back is always the page", async () => {
  for (const person of [member, { id: settings.FOUNDER_DISCORD_ID }]) {
    const reply = await enter(person);
    assert.equal(reply.status, 302);
    assert.equal(reply.headers.get("Location"), "/download");
    assert.match(reply.headers.getSetCookie().at(-1), /; Secure; HttpOnly; SameSite=Lax$/);
    assert.equal((await own.get("/download", passOf(reply))).status, 200);
  }
  for (const [person, status] of [[{ id: "2001" }, 403], [{ id: "2001", roles: ["1"] }, 403], [null, 503]]) {
    const reply = await enter(person);
    assert.equal(reply.status, status);
    assert.equal(passOf(reply), undefined);
  }
});

test("a sign-in of somebody else, an old one or one of the app opens nothing", async () => {
  who = member;
  const [one, two] = [await begin(), await begin()];
  for (const [state, cookie] of [[one.state, two.cookie], [one.state, undefined], ["", one.cookie]]) {
    const reply = await back({ code: "code-of-discord", state }, cookie);
    assert.equal(reply.status, 400);
    assert.equal(passOf(reply), undefined);
  }
  const cancelled = await back({ error: "access_denied", state: one.state }, one.cookie);
  assert.equal(cancelled.status, 403);
  assert.equal(passOf(cancelled), undefined);
  const started = own.start();
  const begun = await own.get(started.link);
  const state = new URL(begun.headers.get("Location")).searchParams.get("state");
  const reply = await back({ code: "code-of-discord", state }, pair(begun)[0]);
  assert.match(reply.headers.get("Location"), /^http:\/\/127\.0\.0\.1:41234\//);
  assert.equal(passOf(reply), undefined);
});

test("signing in here leaves a waiting sign-in of the app as it was", async () => {
  who = { id: settings.FOUNDER_DISCORD_ID };
  const { code, secret, member: before } = await signIn(own);
  await enter(who);
  assert.equal((await own.post("/network/ask", { code, secret })).body.member, before);

  // And while both are still at Discord, in the same browser.
  const begun = await own.get(own.start().link);
  const state = new URL(begun.headers.get("Location")).searchParams.get("state");
  const here = await begin();
  const both = `${pair(begun)[0]}; ${here.cookie}`;
  assert.equal((await back({ code: "code-of-discord", state: here.state }, both)).headers.get("Location"), "/download");
  const reply = await back({ code: "code-of-discord", state }, both);
  assert.match(reply.headers.get("Location"), /^http:\/\/127\.0\.0\.1:41234\/.*[?&]code=/);
});

test("without a valid pass there is neither list nor file", async () => {
  const bucket = await mf.getR2Bucket("RELEASES");
  await bucket.put(`${sha256}-Lalia-Windows-0.0.4.zip`, body);
  const pass = passOf(await enter(member));
  const [name, value] = pass.split("=");
  const [ends, mac] = value.split(".");
  const later = `${Number(ends) + 1}.${mac}`;
  const past = `1000000000.${mac}`;
  for (const cookie of [undefined, `${name}=`, `${name}=${later}`, `${name}=${past}`, `${name}=${ends}.${"A".repeat(43)}`,
    `other=${value}`]) {
    const list = await own.get("/download", cookie);
    assert.equal(list.status, 200);
    assert.match(await list.text(), /Sign in with Discord/);
    const reply = await own.get(path, cookie);
    assert.equal(reply.status, 403);
    assert.doesNotMatch(reply.headers.get("Content-Type"), /octet/);
  }
  const good = await own.get(path, pass);
  assert.equal(good.status, 200);
  assert.equal(good.headers.get("X-Content-Type-Options"), "nosniff");
  assert.deepEqual(Buffer.from(await good.arrayBuffer()), body);
});

test("the page shows the newest version, and no text of it becomes HTML", async () => {
  const pass = passOf(await enter(member));
  const bucket = await mf.getR2Bucket("RELEASES");
  await bucket.delete("latest.json");
  assert.match(await (await own.get("/download", pass)).text(), /no version here yet/);
  await bucket.put("latest.json", JSON.stringify({ version: "0.0.4", news: "- <b>new</b> & \"good\"", files: [
    { system: "Windows", name: "Lalia-Windows-0.0.4.zip", size: 108_000_000, sha256, how: "Unpack it." }] }));
  const reply = await own.get("/download", pass);
  const text = await reply.text();
  assert.match(text, /Version 0\.0\.4/);
  assert.match(text, /108 MB/);
  assert.ok(text.includes(`href="${path}"`));
  assert.ok(text.includes("&#60;b&#62;new&#60;/b&#62; &#38; &#34;good&#34;"));
  const style = /<style>([^]*)<\/style>/.exec(text)[1];
  assert.ok(reply.headers.get("Content-Security-Policy").includes(`'sha256-${hash("sha256", style, "base64")}'`));
  assert.match(reply.headers.get("Content-Security-Policy"), /^default-src 'none';/);
});

test("any part of a file is exactly that part", async () => {
  const bucket = await mf.getR2Bucket("RELEASES");
  await bucket.put(`${sha256}-Lalia-Windows-0.0.4.zip`, body);
  const pass = passOf(await enter(member));
  const get = range => mf.dispatchFetch(origin + path, { headers: { Cookie: pass, Range: range } });
  await fc.assert(fc.asyncProperty(fc.nat(body.length - 1), fc.option(fc.nat(2 * body.length)), async (from, length) => {
    const last = length === null ? null : from + length;
    const reply = await get(`bytes=${from}-${last ?? ""}`);
    const end = Math.min(last ?? body.length - 1, body.length - 1);
    assert.equal(reply.status, 206);
    assert.equal(reply.headers.get("Content-Range"), `bytes ${from}-${end}/${body.length}`);
    assert.deepEqual(Buffer.from(await reply.arrayBuffer()), body.subarray(from, end + 1));
  }), { numRuns: 40 });
  // What is not understood gets the whole file, as the standard allows.
  for (const range of ["bytes=-5", "bytes=9-3", "bytes=1-2,4-5", `bytes=${body.length}-`, "x"]) {
    const reply = await get(range);
    assert.equal(reply.status, 200, range);
    assert.equal((await reply.arrayBuffer()).byteLength, body.length);
  }
});

test("only files of releases can be asked for", async () => {
  const bucket = await mf.getR2Bucket("RELEASES");
  await bucket.put("secret", "x");
  const pass = passOf(await enter(member));
  for (const at of ["/download/latest.json", "/download/secret", `/download/${"0".repeat(64)}/Lalia.zip`,
    `/download/${sha256}/..%2F..%2Fsecret`, `/download/${sha256}/`, `/download/${sha256}/a/b`]) {
    assert.equal((await own.get(at, pass)).status, 404, at);
  }
});

test("what is published is what the page gives out, and a failed upload changes nothing on it", async () => {
  const bucket = await mf.getR2Bucket("RELEASES");
  const release = join(folder, "release");
  mkdirSync(release);
  const name = "lalia-linux-0.0.5.tar.gz";
  writeFileSync(join(release, name), body);
  writeFileSync(join(release, "news.txt"), "- Something new\n");
  writeFileSync(join(release, "release.json"), JSON.stringify({ version: "0.0.5", news: "news.txt",
    files: [{ system: "Linux", name, how: "Unpack it." }] }));
  const pass = passOf(await enter(member));
  const before = await (await own.get("/download", pass)).text();
  await assert.rejects(publish(release, () => { throw new Error("no connection"); }, () => {}), /no connection/);
  assert.equal(await (await own.get("/download", pass)).text(), before);
  const puts = [];
  await publish(release, (key, file) => puts.push([key, readFileSync(file)]), () => {});
  assert.equal(puts.at(-1)[0], "latest.json", "the page would name a file that is not there yet");
  for (const [key, data] of puts) await bucket.put(key, data);
  const text = await (await own.get("/download", pass)).text();
  assert.match(text, /Version 0\.0\.5[^]*Something new/);
  const link = /href="(\/download\/[^"]+)"/.exec(text)[1];
  assert.deepEqual(Buffer.from(await (await own.get(link, pass)).arrayBuffer()), body);
  writeFileSync(join(release, "release.json"), JSON.stringify({ version: "0.0.6", news: "news.txt",
    files: [{ system: "Linux", name, how: "" }] }));
  await assert.rejects(publish(release, () => assert.fail("uploaded"), () => {}), /no name for 0\.0\.6/);
});
