// A drawn history of people who sign in, against the tables "At the service"
// and "The login at the service" in doc/design/membership.md. The rules of the
// roster have their own history, backend/proto/tests/service_props.rs.
import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import { mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";
import fc from "fast-check";
import { Response } from "miniflare";
import { bridge, founder, people } from "../founder.mjs";
import { app, describe, devices, logged, origin, service, settings } from "./runtime.mjs";

const rules = new WebAssembly.Module(readFileSync("rules.wasm"));
// 0 is the founder.
const seen = new Map();
/** Whether a relay asked before there was a roster. Only that writes to the log. */
let failed = false;
const PEOPLE = 4;
const DEVICES = 6;
const BRIDGES = [20, 21];
const discordId = p => String(1000 + p);
const member = p => createHmac("sha256", Buffer.from(settings.MEMBER_KEY, "hex"))
  .update(`lalia/member/v1\n${settings.NETWORK_ID}\n${discordId(p)}\n`).digest("hex");

class World {
  // What Discord says about each person.
  discord = Array(PEOPLE).fill("role");
  down = null;
  version = 0;
  members = new Map();
  devices = new Map();
  roster = null;
  bridge = null;
  /** The name of the one Discord channel here. */
  mirrored = null;
  // Every login that was given out. Only the last of a person counts.
  logins = [];

  constructor() {
    this.folder = mkdtempSync(join(tmpdir(), "service-"));
    this.start();
  }

  start() {
    this.mf = service(this.folder, request => this.answer(request));
    this.app = app(this.mf);
  }

  async restart(aged) {
    await this.mf.dispose();
    if (aged) {
      for (const file of readdirSync(this.folder, { recursive: true }).filter(f => f.endsWith(".sqlite"))) {
        const db = new DatabaseSync(join(this.folder, file));
        const has = db.prepare("SELECT 1 FROM sqlite_schema WHERE name = 'logins'").get();
        if (has) db.exec("UPDATE logins SET ends = ends - 600000");
        db.close();
      }
      this.logins.forEach(login => { login.over = true; });
    }
    this.start();
  }

  async close() {
    await this.mf.dispose();
    rmSync(this.folder, { recursive: true });
  }

  // Discord. The person at the browser is the code that it gave.
  async answer(request) {
    const { pathname } = new URL(request.url);
    const step = { "/api/v10/oauth2/token": "token", "/api/v10/users/@me": "user",
      "/api/v10/users/@me/guilds/111/member": "member" }[pathname];
    assert.ok(step, `asked ${request.url}`);
    if (this.down === step) return new Response("not JSON", { status: 200 });
    if (this.down === `${step} error`) return new Response("{}", { status: 500 });
    if (step === "token") {
      const form = new URLSearchParams(await request.text());
      assert.equal(form.get("client_secret"), settings.DISCORD_CLIENT_SECRET);
      assert.equal(form.get("redirect_uri"), `${origin}/api/auth/callback/discord`);
      return Response.json({ access_token: form.get("code") });
    }
    const p = Number(/^Bearer person-(\d)$/.exec(request.headers.get("Authorization"))[1]);
    if (step === "user") return Response.json({ id: discordId(p), username: `person-${p}` });
    const state = this.discord[p];
    return state === "away" ? new Response("{}", { status: 404 })
      : Response.json({ roles: state === "none" ? ["333"] : ["333", "222"], pending: state === "pending" });
  }

  // The table: the reason why this person may not come in, or null. The role
  // is what Discord said when they signed in.
  refusal(p, role = this.discord[p]) {
    const known = this.members.get(p);
    if (known) return known.active ? null : "person_removed";
    if (p === 0) return null;
    if (role !== "role") return "needs_role";
    return this.version ? null : "not_set_up";
  }

  async signIn(p, fault) {
    const { state, secret, link } = this.app.start();
    const begun = await this.app.get(link);
    assert.equal(begun.status, 302);
    const to = new URL(begun.headers.get("Location"));
    assert.equal(to.origin + to.pathname, "https://discord.com/oauth2/authorize");
    assert.equal(to.searchParams.get("prompt"), "consent");
    const line = begun.headers.get("Set-Cookie");
    assert.match(line, /^__Host-[^;]+; Path=\/; Max-Age=600; Secure; HttpOnly; SameSite=Lax$/);
    let cookie = line.split(";")[0];
    const back = new URLSearchParams({ state: to.searchParams.get("state") });
    if (fault === "cancel") back.set("error", "access_denied");
    else back.set("code", `person-${p}`);
    if (fault === "other browser") cookie = null;
    if (fault === "second sign-in") {
      cookie = (await this.app.get(this.app.start().link)).headers.get("Set-Cookie").split(";")[0];
    }
    if (fault === "other state") back.set("state", state);
    const done = await this.app.get(`/api/auth/callback/discord?${back}`, cookie);
    if (["other browser", "second sign-in", "other state"].includes(fault)) {
      assert.equal(done.status, 400);
      assert.equal(done.headers.get("Location"), null);
      assert.match(await done.text(), /This sign-in has expired/);
      return null;
    }
    const answer = new URL(done.headers.get("Location"));
    assert.equal(answer.origin + answer.pathname, "http://127.0.0.1:41234/lalia");
    assert.match(done.headers.get("Set-Cookie"), /^__Host-lalia-join=; .*Max-Age=0;/);
    const { state: same, ...rest } = Object.fromEntries(answer.searchParams);
    assert.equal(same, state);
    const down = this.down && !(p === 0 && this.down.startsWith("member"));
    const error = fault === "cancel" ? "cancelled" : down ? "unavailable" : this.refusal(p);
    this.count("sign in", error);
    if (error) {
      assert.deepEqual(rest, { error });
      return null;
    }
    assert.deepEqual(Object.keys(rest), ["code"]);
    const login = { p, role: this.discord[p], secret, code: rest.code, device: null, over: false };
    this.logins.filter(other => other.p === p).forEach(other => { other.over = true; });
    this.logins.push(login);
    return login;
  }

  async ask(login, secret = login.secret) {
    const { status, body } = await this.app.post("/network/ask", { code: login.code, secret });
    assert.equal(status, 200);
    const refused = login.over || secret !== login.secret ? "expired" : this.refusal(login.p, login.role);
    assert.deepEqual(body, refused ? { refused } : { network: settings.NETWORK_ID, signer: settings.SIGNER,
      member: member(login.p), account: `person-${login.p}`, name: this.members.get(login.p)?.name ?? null });
  }

  // What each request came to, to see that a history reaches every answer.
  count(what, answer) {
    const key = `${what}: ${answer ?? "done"}`;
    seen.set(key, (seen.get(key) ?? 0) + 1);
  }

  // True if the device is in afterwards.
  async join(login, d, { secret = login.secret, name = `name ${login.p}`, proofFor = login.p } = {}) {
    const request = devices.join(d, member(proofFor), name);
    const { status, body } = await this.app.post("/network/join", { code: login.code, secret, request });
    assert.equal(status, 200);
    const known = this.devices.get(d);
    let refused = null;
    if (login.over || secret !== login.secret || (login.device !== null && login.device !== d)) refused = "expired";
    else if (this.refusal(login.p, login.role)) refused = this.refusal(login.p, login.role);
    else if (!name) refused = "name";
    else if (known && known.owner !== login.p) refused = "device_taken";
    else if (known && !known.active) refused = "device_removed";
    else if (proofFor !== login.p) refused = "wrong";
    this.count("join", refused);
    if (refused) {
      assert.deepEqual(body, { refused });
      return false;
    }
    login.device = d;
    if (!known) {
      this.version++;
      if (!this.members.has(login.p)) this.members.set(login.p, { name, active: true, role: login.p ? "Member" : "Founder" });
      this.devices.set(d, { owner: login.p, active: true, confirmed: false });
      this.follow();
    }
    this.check(body.roster);
    return true;
  }

  own(p) {
    return [...this.devices.values()].filter(d => d.owner === p && d.active);
  }

  // Without a confirmed device, the only one left counts as confirmed.
  follow() {
    for (const p of this.members.keys()) {
      const own = this.own(p);
      if (own.length === 1) own[0].confirmed = true;
    }
  }

  // "Yes, this new device is mine", said on `by`.
  async yes(by, d) {
    const from = this.devices.get(by);
    const to = this.devices.get(d);
    if (!from || !to) return;
    const request = devices.yes(by, this.version, member(from.owner), d);
    const { status, body } = await this.app.post("/network/change", { request });
    assert.equal(status, 200);
    const owner = this.members.get(from.owner);
    let refused = null;
    if (!owner.active) refused = "person_removed";
    else if (!from.active) refused = "device_removed";
    else if (!to.active) refused = "removed_already";
    else if (to.confirmed) refused = null;
    else if (!from.confirmed) refused = "device_unconfirmed";
    else if (from.owner !== to.owner) refused = "not_allowed";
    this.count("yes", refused);
    if (refused) {
      assert.deepEqual(body, { refused });
      return;
    }
    if (!to.confirmed) {
      this.version++;
      to.confirmed = true;
    }
    this.check(body.roster);
  }

  // The holder of the key removes a device of the founder.
  async lost(d) {
    const said = [];
    const post = async (what, request) => (await this.app.post(`/network/${what}`, { request })).body;
    const code = devices.code(d);
    const keys = { network: settings.NETWORK_ID, signer: settings.SIGNER, secrets: settings };
    const worked = await founder(code, keys, rules, post, line => said.push(line));
    const known = this.devices.get(d);
    const may = known?.active && known.owner === 0 && this.own(0).length > 1;
    this.count("lost", may ? null : "refused");
    assert.equal(worked, Boolean(may), said.join("\n"));
    if (!may) return;
    this.version++;
    known.active = false;
    this.follow();
    const active = [...this.members.values()].filter(m => m.active).length;
    assert.deepEqual(await people(keys, rules, post), { all: active, without: 0 });
    const left = this.own(0).filter(d => d.confirmed).length;
    assert.equal(said.filter(line => line.endsWith("  confirmed")).length, left);
  }

  // The holder of the key lets in the bridge of a line, or removes the one there is.
  async letBridge(d, letIn) {
    const said = [];
    const post = async (what, request) => (await this.app.post(`/network/${what}`, { request })).body;
    const keys = { network: settings.NETWORK_ID, signer: settings.SIGNER, secrets: settings };
    const worked = await bridge(letIn ? devices.bridgeLine(d) : undefined, keys, rules, post, line => said.push(line));
    const { d: there, active } = this.bridge ?? {};
    const [expected, words, signed] = !this.version ? [false, /^There is no network yet/]
      : !letIn && !this.bridge ? [false, /^There is no bridge/]
      : !letIn ? [true, active ? /can't come back/ : /^The bridge is removed already/, active]
      : !this.bridge ? [true, /^The bridge is in\. .*\nnetwork-[0-9a-f]{128}-[0-9a-f]{8}$/, true]
      : there !== d ? [false, /^A bridge was here before/]
      : active ? [true, /^This bridge is in already.*\nnetwork-/] : [false, /^This bridge was removed/];
    this.count(letIn ? "bridge in" : "bridge out", words);
    assert.match(said.join("\n"), words);
    assert.equal(worked, expected);
    if (!signed) return;
    this.version++;
    this.bridge = { d: letIn ? d : there, active: letIn };
  }

  heard(d) {
    return !this.version ? "not_set_up" : this.bridge?.d !== d ? "device_unknown" : this.bridge.active ? null : "device_removed";
  }

  // The bridge gives the channel another name, at times from an old one.
  async mirror(d, right, to) {
    const from = right ? this.mirrored : "an old name";
    const { status, body } = await this.app.post("/network/change", { request: devices.mirror(d, 0, 7, from, to) });
    assert.equal(status, 200);
    const refused = this.heard(d);
    this.count("mirror", refused);
    if (refused) {
      assert.deepEqual(body, { refused });
      return;
    }
    if ((this.mirrored === null || right) && this.mirrored !== to) {
      this.version++;
      this.mirrored = to;
    }
    this.check(body.roster);
  }

  async change(kind, by, p, behind) {
    const request = devices[kind](by, this.version - behind, member(p));
    const { status, body } = await this.app.post("/network/change", { request });
    assert.equal(status, 200);
    const from = this.devices.get(by);
    const known = this.members.get(p);
    const owner = from && this.members.get(from.owner);
    const sets = kind === "makeAdmin" || kind === "removeAdmin";
    const holds = known && (sets ? known.active && known.role === (kind === "makeAdmin" ? "Admin" : "Member")
      : known.active === (kind === "letIn"));
    // A device by login acts for a plain member.
    const role = from?.confirmed ? owner.role : "Member";
    const right = kind === "letIn" ? role !== "Member"
      : role === "Founder" ? known?.role !== "Founder" : role === "Admin" && !sets && known?.role === "Member";
    let refused = null;
    if (!this.version) refused = "not_set_up";
    else if (!from) refused = "device_unknown";
    else if (!this.members.get(from.owner).active) refused = "person_removed";
    else if (!from.active) refused = "device_removed";
    // Who is in already may be let in by anybody. Everything else needs the
    // right, also when it is done already, and a login does not have it.
    else if (holds && (kind === "letIn" || right)) refused = null;
    else if (behind) refused = "stale";
    else if (!known) refused = "unknown_member";
    else if (sets && !known.active) refused = "removed_already";
    else if (role !== owner.role) refused = "device_unconfirmed";
    else if (!right) refused = "not_allowed";
    else if (kind === "makeAdmin" && !this.own(p).some(d => d.confirmed)) refused = "no_confirmed_device";
    this.count(from && !from.confirmed && holds ? `${kind}, held, by login` : kind, refused);
    if (refused) {
      assert.equal(body.refused, refused);
      if (refused !== "stale") assert.equal(body.roster, undefined);
      else this.check(body.roster);
      return;
    }
    if (!holds) {
      this.version++;
      if (sets) known.role = kind === "makeAdmin" ? "Admin" : "Member";
      else known.active = kind === "letIn";
      if (kind === "letIn") known.role = "Member";
      if (kind === "remove") this.devices.forEach(d => { if (d.owner === p) d.active = false; });
    }
    this.check(body.roster);
  }

  async read(d, roster) {
    const { status, body } = await this.app.post("/network/read", { request: devices.read(d, roster) });
    assert.equal(status, 200);
    const from = this.devices.get(d);
    const refused = !this.version ? "not_set_up" : !from ? "device_unknown"
      : !this.members.get(from.owner).active ? "person_removed" : !from.active ? "device_removed" : null;
    this.count("read", refused);
    if (refused) assert.deepEqual(body, { refused });
    else this.check(body.roster);
  }

  async bridgeStarts(d) {
    const { body } = await this.app.post("/network/read", { request: devices.read(d, null) });
    const refused = this.heard(d);
    if (refused) assert.deepEqual(body, { refused });
    else this.check(body.roster);
    if (!this.version) return;
    const reply = await this.app.relay(devices.id(d));
    this.count("relay for a bridge", !refused);
    assert.equal(reply.status, refused ? 403 : 200);
    assert.equal(await reply.text(), String(!refused));
  }

  async relay(d) {
    const id = devices.id(d);
    const reply = await this.app.relay(id);
    if (!this.version) {
      failed = true;
      assert.equal(reply.status, 503, "without a roster the relays go on with what they know");
      return;
    }
    const from = this.devices.get(d);
    const listed = Boolean(from?.active && this.members.get(from.owner).active);
    this.count("relay", listed);
    assert.equal(reply.status, listed ? 200 : 403);
    assert.equal(await reply.text(), String(listed));
    assert.equal(reply.headers.get("X-Lalia-Endpoint"), id);
  }

  // Every answer has the newest roster, and a device would take it.
  check(roster) {
    const said = describe(roster);
    assert.ok(said, "a device refuses this roster");
    assert.equal(said.version, this.version);
    assert.deepEqual(said.members, new Map([...this.members].map(([p, { active, role, name }]) => [member(p), { active, role, name }])));
    assert.deepEqual(said.devices, new Map([...this.devices]
      .map(([d, { active, owner }]) => [devices.id(d), { active, owner: member(owner) }])));
    assert.deepEqual(said.bridges, this.bridge ? [{ id: devices.id(this.bridge.d), active: this.bridge.active }] : []);
    assert.deepEqual(said.mirrored, this.mirrored === null ? [] : [this.mirrored]);
    // A removed person stays in the list of a channel, and may read nothing.
    const readers = said.readers.filter(id => said.members.get(id).active);
    const active = [...this.members].filter(([, m]) => m.active).map(([p]) => member(p));
    // Everybody is in General and in the channel from Discord.
    const all = this.mirrored === null ? active : [...active, ...active];
    assert.deepEqual(readers.sort(), all.sort());
    this.roster = roster;
  }
}

const person = fc.nat(PEOPLE - 1);
const device = fc.nat(DEVICES - 1);
const often = (value, ...others) => fc.oneof({ weight: 6, arbitrary: fc.constant(value) },
  { weight: 2, arbitrary: fc.constantFrom(...others) });
const faults = ["cancel", "other browser", "second sign-in", "other state"];
const step = fc.oneof(
  { weight: 6, arbitrary: fc.record({ op: fc.constant("sign in"), p: person, fault: often(null, ...faults), join: fc.boolean(), d: device }) },
  { weight: 5, arbitrary: fc.record({ op: fc.constant("join"), pick: fc.nat(), d: device, how: often("right", "wrong secret", "no name", "foreign proof") }) },
  { weight: 2, arbitrary: fc.record({ op: fc.constant("ask"), pick: fc.nat(), right: often(true, false) }) },
  { weight: 4, arbitrary: fc.record({ op: fc.constant("discord"), p: person, state: fc.constantFrom("role", "none", "pending", "away") }) },
  { weight: 1, arbitrary: fc.record({ op: fc.constant("down"), step: fc.constantFrom(null, "token", "user", "member", "token error", "user error", "member error") }) },
  { weight: 9, arbitrary: fc.record({ op: fc.constant("change"), kind: fc.constantFrom("remove", "letIn", "makeAdmin", "makeAdmin", "removeAdmin"), pick: fc.nat(), by: device, p: often(1, 0, 2, 3), own: fc.boolean(), behind: often(0, 1) }) },
  { weight: 2, arbitrary: fc.record({ op: fc.constant("read"), d: device, brings: fc.boolean() }) },
  { weight: 5, arbitrary: fc.record({ op: fc.constant("yes"), pick: fc.nat(), d: device, own: often(true, false) }) },
  { weight: 1, arbitrary: fc.record({ op: fc.constant("lost"), d: device }) },
  { weight: 2, arbitrary: fc.record({ op: fc.constant("relay"), d: device }) },
  { weight: 6, arbitrary: fc.record({ op: fc.constant("bridge"), d: often(...BRIDGES), what: fc.constantFrom("mirror", "mirror", "mirror", "start", "in", "in", "in", "out"),
    right: often(true, false), to: fc.constantFrom("tea", "🫖 Tea Time") }) },
  { weight: 1, arbitrary: fc.record({ op: fc.constant("restart"), aged: fc.boolean() }) },
);

// The founder's device by login asks to remove who is removed already.
const again = [2, [
  { op: "change", kind: "remove", pick: 0, by: 0, p: 1, own: false, behind: 0 },
  { op: "sign in", p: 0, fault: null, join: true, d: 2 },
  ...[0, 1].map(behind => ({ op: "change", kind: "remove", pick: 3, by: 1, p: 1, own: false, behind })),
]];

const runs = Number(process.env.RUNS ?? 30);
// The tests of the app run the same cases against their model of the logins.
for (const [name, steps] of Object.entries(JSON.parse(readFileSync("tests/logins.json", "utf8")))) {
  test(name, async () => {
    const w = new World();
    try {
      w.discord.fill("role");
      const logins = {};
      for (const [what, ...rest] of steps) {
        if (what === "expire") {
          await w.restart(true);
        } else if (what === "login") {
          const [login, p] = rest;
          logins[login] = await w.signIn(p);
        } else {
          const [p, d] = rest.filter(Number.isInteger);
          const { code, secret } = logins[rest[0]];
          const { body } = await w.app.post(`/network/${what}`, { code, secret: rest.includes("wrong secret") ? "x".repeat(43) : secret,
            ...what === "join" && { request: devices.join(d, member(p), rest.includes("no name") ? "" : "name") } });
          assert.equal(body.refused ?? "yes", rest.at(-1), `${what} ${rest}`);
          if (what === "join" && !body.refused) w.version ||= 1;
        }
      }
    } finally {
      await w.close();
    }
  });
}

test("signing in follows its tables", async () => {
  // Mostly some people are in already.
  const begun = often(2, 0, 1, 3);
  await fc.assert(fc.asyncProperty(begun, fc.array(step, { minLength: 10, maxLength: 45 }), async (people, steps) => {
    const w = new World();
    try {
      for (let p = 0; p < people; p++) await w.join(await w.signIn(p), p);
      for (const s of steps) {
        const login = w.logins.length && s.pick !== undefined ? w.logins[s.pick % w.logins.length] : null;
        switch (s.op) {
          case "sign in": {
            const own = await w.signIn(s.p, s.fault);
            if (own && s.join) await w.join(own, s.d);
            break;
          }
          case "ask": if (login) await w.ask(login, s.right ? undefined : "x".repeat(43)); break;
          case "join": if (login) {
            await w.join(login, s.d, { "wrong secret": { secret: "x".repeat(43) }, "no name": { name: "" },
              "foreign proof": { proofFor: (login.p + 1) % PEOPLE } }[s.how]);
          } break;
          case "discord": w.discord[s.p] = s.state; break;
          case "down": w.down = s.step; break;
          // Mostly a device that is in, and often one of the founder. At
          // times it asks about its own person, mostly after a mere login.
          case "change": {
            const mere = [...w.devices].filter(([, d]) => s.own && d.owner && d.active && !d.confirmed).map(([d]) => d);
            const known = mere.length ? mere : [...w.devices].flatMap(([d, { owner }]) => owner ? [d] : [d, d]);
            const by = known.length && s.by ? known[s.pick % known.length] : s.by;
            const own = s.own && w.devices.get(by)?.owner;
            await w.change(s.kind, by, own || s.p, w.version > 1 ? s.behind : 0);
            break;
          }
          // Mostly between two devices of one person.
          case "yes": {
            const known = [...w.devices.keys()];
            if (!known.length) break;
            const by = known[s.pick % known.length];
            const others = known.filter(d => d !== by && w.devices.get(d).owner === w.devices.get(by).owner);
            await w.yes(by, s.own && others.length ? others[s.d % others.length] : s.d);
            break;
          }
          case "lost": await w.lost(s.d); break;
          case "bridge": {
            if (s.what === "mirror") await w.mirror(s.d, s.right, s.to);
            else if (s.what === "start") await w.bridgeStarts(s.d);
            else await w.letBridge(s.d, s.what === "in");
          } break;
          case "read": await w.read(s.d, s.brings ? w.roster : null); break;
          case "relay": await w.relay(s.d); break;
          case "restart": await w.restart(s.aged); break;
        }
      }
      // From here everybody who was not removed gets in, all at once.
      w.down = null;
      w.discord.fill("role");
      const login = await w.signIn(0);
      assert.ok(login);
      assert.ok(await w.join(login, DEVICES));
      // All the others of the founder are lost.
      for (let d = 0; d < DEVICES; d++) if (w.devices.get(d)?.active && w.devices.get(d).owner === 0) await w.lost(d);
      // Its next device is confirmed by it.
      const second = DEVICES + PEOPLE;
      assert.ok(await w.join(await w.signIn(0), second));
      await w.yes(DEVICES, second);
      assert.ok(w.devices.get(second).confirmed);
      for (let p = 1; p < PEOPLE; p++) if (w.members.get(p)?.active === false) await w.change("letIn", DEVICES, p, 0);
      const late = [];
      for (let p = 1; p < PEOPLE; p++) late.push(await w.signIn(p));
      const replies = await Promise.all(late.map((login, i) => w.app.post("/network/join", { code: login.code,
        secret: login.secret, request: devices.join(DEVICES + 1 + i, member(login.p), "late") })));
      late.forEach((login, i) => {
        w.version++;
        if (!w.members.has(login.p)) w.members.set(login.p, { name: "late", active: true, role: "Member" });
        w.devices.set(DEVICES + 1 + i, { owner: login.p, active: true });
        login.device = DEVICES + 1 + i;
        assert.equal(replies[i].body.refused, undefined);
      });
      await w.read(DEVICES, null);
      for (let d = 0; d <= DEVICES + late.length; d++) await w.relay(d);
    } finally {
      await w.close();
    }
  }), { numRuns: runs, examples: process.env.PATH_OF ? [] : [again], seed: Number(process.env.SEED ?? Date.now() % 1e9),
    // To see a failure at once, and again without the runs before it.
    endOnFailure: Boolean(process.env.QUICK || process.env.PATH_OF), path: process.env.PATH_OF ?? "" });
  assert.deepEqual([...new Set(logged)], failed ? ["The service could not answer"] : []);
  console.log(Object.fromEntries(seen));
});
