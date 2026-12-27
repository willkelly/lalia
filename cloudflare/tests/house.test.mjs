// The command and two copies of the rules, one here and one at the service.
// All devices, accounts, keys and requests stay in this process.
import assert from "node:assert/strict";
import { createPrivateKey, sign } from "node:crypto";
import { readFileSync } from "node:fs";
import test from "node:test";
import { bridge, house } from "../founder.mjs";
import { load } from "../rules.mjs";
import { describe, devices, network, signer, signingKey } from "./devices.mjs";

const rules = new WebAssembly.Module(readFileSync("rules.wasm"));
const keys = { network, signer, secrets: { ROSTER_SIGNING_KEY: signingKey } };
const unhex = text => Buffer.from(text, "hex");
const key = createPrivateKey({ key: unhex(signingKey), format: "der", type: "pkcs8" });
const line = devices.houseLine(2);

function service() {
  const call = load(rules);
  assert.equal(call("start", unhex(network), unhex(signer)).kind, "holds");
  const newest = () => Buffer.from(call("newest").data).toString("base64");
  const post = (what, request, ...login) => {
    let answer = call(what, ...login, Buffer.from(request, "base64"));
    if (answer.kind === "refused") return { refused: Buffer.from(answer.data).toString() };
    if (answer.kind === "sign") answer = call("signed", sign(null, answer.data, key));
    assert.equal(answer.kind, "holds");
    return { roster: newest() };
  };
  const join = device => {
    const member = Buffer.alloc(32, device + 1);
    const request = devices.join(device, member.toString("hex"), device ? "Friend" : "Founder");
    assert.ok(post("join", request, Buffer.of(device ? 1 : 0), member).roster);
  };
  return { post, newest, join };
}

async function approve(line, send, expected, words, reads = 1, stored = keys) {
  let opened = 0;
  const said = [];
  const result = await house(line, () => { opened++; return stored; }, rules, send, text => said.push(text));
  assert.equal(opened, reads);
  assert.equal(result, expected, said.join("\n"));
  assert.equal(said.length, 1);
  assert.match(said[0], words);
  assert.ok(!said[0].includes(signingKey.slice(-64)));
}

test("a damaged or misbound line never asks for the PIN", async () => {
  for (const bad of [devices.bridgeLine(2), line.slice(0, -1), devices.houseLine(2, "03".repeat(32))]) {
    await approve(bad, assert.fail, false, /invalid/, 0);
  }
  await approve(line, assert.fail, false, /another network/, 1, { ...keys, network: "09".repeat(32) });
});

test("one ordinary member, even after a lost answer; removal lasts", async () => {
  const { post, newest, join } = service();
  await approve(line, post, false, /no network/);
  join(0);
  const read = (what, request) => {
    assert.equal(what, "read");
    return post(what, request);
  };
  await approve(devices.houseLine(0), read, false, /conflict/);
  assert.ok(await bridge(devices.bridgeLine(3), keys, rules, post, () => {}));
  await approve(devices.houseLine(3), read, false, /conflict/);
  const before = describe(newest());
  const lost = (what, request) => {
    const reply = post(what, request);
    if (what === "change") throw new Error("lost answer");
    return reply;
  };
  await assert.rejects(house(line, () => keys, rules, lost, assert.fail), /lost answer/);
  const saved = newest();
  await approve(line, read, true, /^House is already in the network\.$/);
  assert.equal(newest(), saved);
  const after = describe(saved);
  assert.equal(after.version, before.version + 1);
  assert.deepEqual(after.bridges, before.bridges);
  assert.equal(after.members.size, 2);
  const { active, owner } = after.devices.get(devices.id(2));
  assert.ok(active);
  assert.deepEqual(after.members.get(owner), { active: true, role: "Member", name: "House" });
  assert.ok(after.readers.includes(owner));
  assert.equal(post("read", devices.read(2)).roster, saved);
  assert.ok(post("change", devices.remove(0, after.version, owner)).roster);
  await approve(line, read, false, /removed/);
  assert.equal(post("read", devices.read(2)).refused, "person_removed");
  await approve(devices.houseLine(4), post, true, /ordinary member/);
  assert.notEqual(describe(newest()).devices.get(devices.id(4)).owner, owner);
  await approve(line, read, false, /removed/);
});

test("a concurrent join wins; only a new command can add House", async () => {
  const { post, newest, join } = service();
  join(0);
  const sent = [];
  const race = (what, request) => {
    sent.push(what);
    if (what === "change") join(1);
    return post(what, request);
  };
  await approve(line, race, false, /^Somebody else joined at the same moment\. Run this again\.$/);
  assert.deepEqual(sent, ["read", "change"]);
  const before = describe(newest());
  assert.ok(before.devices.has(devices.id(1)));
  assert.ok(!before.devices.has(devices.id(2)));
  await approve(line, post, true, /^Added House to the network as an ordinary member\.$/);
  const after = describe(newest());
  assert.equal(after.version, before.version + 1);
  for (const [id, member] of before.members) assert.deepEqual(after.members.get(id), member);
  assert.ok(after.devices.has(devices.id(2)));
});

test("an old service or an answer without House never counts as success", async () => {
  const { post, newest, join } = service();
  join(0);
  const answer = reply => (what, request) => what === "read" ? post(what, request) : reply;
  await approve(line, answer({ refused: "wrong" }), false, /^The sign-in service is too old for this\. Deploy/);
  await approve(line, answer({ roster: newest() }), false, /does not confirm/);
  const wrong = { ...keys, signer: devices.id(1) };
  await assert.rejects(house(line, () => wrong, rules, () => ({ roster: newest() }), assert.fail), /did not sign/);
});
