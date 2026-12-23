import assert from "node:assert/strict";
import { generateKeyPairSync, hash, randomBytes, sign } from "node:crypto";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";
import fc from "fast-check";
import { codeLifetime, lifetime, Registry, step } from "./registration.mjs";
import { handle } from "./http.mjs";
import { throttle, throttleMember } from "./limits.mjs";
import worker, { Registration, relayAccess } from "./worker.mjs";

const origin = "https://auth.example.org";
const env = { PUBLIC_ORIGIN: origin };
const attempt = () => randomBytes(32).toString("hex");
const account = "lalia_member-1";
const otherAccount = "lalia_member-2";

function device() {
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  const endpoint = Buffer.from(publicKey.export({ format: "jwk" }).x, "base64url").toString("hex");
  const id = attempt();
  return (kind, { server = origin, issued_at = 1800000000, attempt = id, code } = {}) => {
    const fields = [`lalia/registration/${kind}`, server, attempt, endpoint, issued_at];
    if (kind === "finish") fields.push(code);
    const message = fields.join("\n") + "\n";
    const signature = sign(null, Buffer.from(message), privateKey).toString("hex");
    return { endpoint, attempt, issued_at, signature, code };
  };
}

// Adapt Node's real SQLite engine to the synchronous DO storage interface.
function storage(db) {
  return {
    sql: {
      exec(query, ...args) {
        if (/^\s*(CREATE|ALTER)/.test(query)) return db.exec(query);
        const rows = db.prepare(query).all(...args);
        return { toArray: () => rows };
      },
    },
    alarmWrites: 0,
    async getAlarm() {
      return this.due ?? null;
    },
    async setAlarm(time) {
      this.alarmWrites++;
      this.due = time;
    },
    transactionSync(fn) {
      db.exec("BEGIN");
      try {
        const value = fn();
        db.exec("COMMIT");
        return value;
      } catch (error) {
        db.exec("ROLLBACK");
        throw error;
      }
    },
  };
}

function fixture(t) {
  const db = new DatabaseSync(":memory:");
  t.after(() => db.close());
  const store = storage(db);
  const f = {
    now: 1800000000000,
    store, registry: new Registry(store),
    async alarm() {
      f.now = Math.max(f.now, store.due);
      store.due = null;
      await f.registry.alarm(f.now);
    },
    rows: () => db.prepare("SELECT * FROM attempts").all(),
    restart: () => { f.registry = new Registry(store); },
  };
  f.authorize = async id => ({ id });
  const AUTH_DB = { prepare: () => ({ bind: (...args) => ({ first: () => f.authorize(...args) }) }) };
  f.request = (url, init) => handle(new Request(url, init), { ...env, AUTH_DB }, f.registry, () => f.now);
  f.json = (path, body) => f.request(origin + path, {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body),
  });
  f.post = (kind, proof) => f.json(`/register/${kind}`, proof);
  f.begin = async client => {
    const response = await f.post("begin", client("begin", { issued_at: f.now / 1000 }));
    assert.equal(response.status, 200);
    const result = await response.json();
    assert.equal(result.status, "pending");
    const ticket = new URL(result.browser_url).hash.slice("#ticket=".length);
    assert.match(ticket, /^[a-f0-9]{64}$/);
    assert.equal(result.browser_url, `${origin}/register/open#ticket=${ticket}`);
    return ticket;
  };
  f.lookup = ticket => f.json("/internal/lookup", { ticket });
  f.confirm = (ticket, account_id = account) => f.json("/internal/confirm", { ticket, account_id, session_id: "session" });
  f.code = async (ticket, account_id) => {
    const response = await f.confirm(ticket, account_id);
    assert.equal(response.status, 200);
    assert.match(response.headers.get("Content-Type"), /^text\/html/);
    assert.match(response.headers.get("Content-Security-Policy"), /frame-ancestors 'none'/);
    assert.equal(response.headers.get("Set-Cookie"), null);
    assert.equal(response.headers.get("Cache-Control"), "no-store");
    const body = await response.text();
    assert.match(body, /only in your own Lalia/);
    assert.match(body, /Never share/);
    return body.match(/<code>([0-9]{8})<\/code>/)[1];
  };
  f.finish = (client, code) => f.post("finish", client("finish", { code, issued_at: f.now / 1000 }));
  return f;
}

test("relay checks the authenticated registration and account again on each handshake", async t => {
  const f = fixture(t);
  const client = device();
  const { endpoint } = client("begin");
  const token = attempt();
  const config = { ...env, RELAY_TOKEN_SHA256: hash("sha256", token) };
  const headers = { "X-Iroh-Endpoint-Id": endpoint, Authorization: `Bearer ${token}` };
  const ctx = { exports: { Registration: { getByName(name) {
    assert.equal(name, origin);
    return { fetch(request) {
      assert.equal(request.headers.has("Authorization"), false);
      return f.request(request);
    } };
  } } } };
  const check = async (allowed, init = {}, url = `${origin}/relay-auth`, settings = config) => {
    const reply = await relayAccess(new Request(url, { method: "POST", headers, ...init }), settings, ctx);
    assert.equal(reply.status, allowed ? 200 : 403);
    assert.equal(await reply.text(), String(allowed));
    assert.equal(reply.headers.get("Cache-Control"), "no-store");
  };
  await check(false);
  const code = await f.code(await f.begin(client));
  await check(false);
  await f.finish(client, code);
  f.restart();
  await check(true, { headers: { ...headers, "X-Iroh-NodeId": endpoint } });
  const down = { exports: { Registration: { getByName: () => ({
    fetch: async () => new Response("unavailable", { status: 503 }),
  }) } } };
  const outage = await relayAccess(new Request(`${origin}/relay-auth`, { method: "POST", headers }), config, down);
  assert.equal(outage.status, 503);
  assert.equal(await outage.text(), "false");
  assert.equal(outage.headers.has("X-Lalia-Endpoint"), false);
  await check(false, { method: "GET" });
  await check(false, { body: "unexpected" });
  await check(false, {}, `${origin}/relay-auth?endpoint=${endpoint}`);
  await check(false, {}, undefined, env);
  for (const other of [
    { "X-Iroh-Endpoint-Id": endpoint },
    { "X-Iroh-NodeId": endpoint, Authorization: headers.Authorization },
    { ...headers, Authorization: `Bearer ${attempt()}` },
    { ...headers, "X-Iroh-Endpoint-Id": attempt() },
    { ...headers, Cookie: "browser" },
    { ...headers, Origin: origin },
  ]) await check(false, { headers: other });
  f.authorize = () => null;
  await check(false);
  f.authorize = id => {
    assert.equal(id, account);
    assert.ok(f.registry.remove(id, endpoint));
    return { id };
  };
  await check(false);
  await check(false);
});

test("two devices retain exactly the identity each confirmed across retries, expiry and restarts", () => {
  const action = fc.record({
    key: fc.integer({ min: 0, max: 1 }),
    kind: fc.constantFrom("begin", "confirm", "confirm", "finish", "wrong", "restart", "stale", "other",
      "remove", "cancel", "cancel-account"),
    account_id: fc.constantFrom(account, otherAccount),
    elapsed: fc.constantFrom(0, 0, 1, 119999, 120000, 599999, 600000),
  });
  fc.assert(fc.property(fc.array(action, { minLength: 5, maxLength: 40 }), actions => {
    const db = new DatabaseSync(":memory:");
    try {
      const disk = storage(db);
      let registry = new Registry(disk);
      let now = 0;
      let serial = 0;
      const devices = [0, 1].map(key => ({ endpoint: `key${key}`, attempt: `attempt${key}` }));
      const links = new Map();
      const requests = new Map();
      const call = (key, kind, extra) => registry.device({ ...devices[key], now, kind, ...extra });
      const linked = key => ({ status: "registered", account_id: links.get(key) });
      function begin(key) {
        const ticket = `ticket${++serial}`;
        const result = call(key, "begin", { ticket });
        if (links.has(key)) return assert.deepEqual(result, linked(key));
        if (!requests.has(key)) requests.set(key, { ticket, start: now });
        assert.deepEqual(result, { status: "pending", ticket: requests.get(key).ticket });
      }
      begin(0);
      begin(1);
      for (const { key, kind, account_id, elapsed } of actions) {
        now += elapsed;
        for (const [id, request] of requests) {
          if (now - request.start >= 600000) requests.delete(id);
          else if (now - request.issued >= 120000) request.code = null;
        }
        const request = requests.get(key);
        if (kind === "restart") registry = new Registry(disk);
        else if (kind === "begin") begin(key);
        else if (kind === "cancel-account") {
          registry.cancelAccount(account_id);
          for (const pending of requests.values()) {
            if (pending.account_id === account_id) pending.code = null;
          }
        }
        else if (kind === "cancel") {
          const owns = !!request?.code && request.account_id === account_id;
          const cancelled = registry.cancelCode(account_id, devices[key].endpoint,
            request?.confirmation ?? "stale", now);
          assert.equal(cancelled, owns);
          if (owns) request.code = null;
        }
        else if (kind === "remove") {
          const owned = links.get(key) === account_id;
          assert.equal(registry.remove(account_id, devices[key].endpoint), owned);
          if (owned) links.delete(key);
        }
        else if (kind === "other") {
          assert.deepEqual(call(1 - key, "finish", {
            attempt: devices[key].attempt, digest: request?.code ?? "old",
          }), { error: links.has(key) || request ? "attempt_taken"
            : requests.has(1 - key) ? "attempt_in_progress" : "unknown_attempt" });
        } else if (kind === "confirm" || kind === "stale") {
          const ticket = kind === "stale" ? "unissued" : request?.ticket;
          const digest = `code${++serial}`;
          const confirmation = `handle${serial}`;
          const result = registry.confirm({ kind: "confirm", ticket: ticket ?? "old", account_id, digest, confirmation, now });
          if (!request || kind === "stale") assert.equal(result, "invalid_ticket");
          else if (request.code) assert.equal(result, "code_active");
          else {
            assert.equal(result, null);
            Object.assign(request, { code: digest, confirmation, issued: now, account_id, guesses: 0 });
          }
        } else {
          const digest = kind === "finish" && request?.code ? request.code : "wrong";
          const result = call(key, "finish", { digest });
          if (links.has(key)) assert.deepEqual(result, linked(key));
          else if (!request) assert.deepEqual(result, { error: "unknown_attempt" });
          else if (!request.code) assert.deepEqual(result, { error: "code_unavailable" });
          else if (kind === "wrong") {
            if (++request.guesses === 5) request.code = null;
            assert.deepEqual(result, { error: request.code ? "invalid_code" : "code_exhausted" });
          } else {
            links.set(key, request.account_id);
            requests.delete(key);
            assert.deepEqual(result, linked(key));
          }
        }
        for (const owner of [account, otherAccount]) {
          const expected = devices.filter((_, id) => links.get(id) === owner).map(d => d.endpoint);
          assert.deepEqual(registry.endpoints(owner), expected);
          assert.deepEqual(registry.pending(owner, now).map(p => p.endpoint),
            devices.filter((_, id) => requests.get(id)?.code && requests.get(id).account_id === owner)
              .map(d => d.endpoint));
        }
        for (const id of devices.keys()) {
          const r = requests.get(id);
          const expected = links.has(id) ? linked(id) : !r ? { error: "unknown_attempt" }
            : { status: r.code ? "code_required" : r.issued == null ? "pending" : "retry" };
          assert.deepEqual(call(id, "status"), expected);
        }
      }
    } finally {
      db.close();
    }
  }), { numRuns: 250 });
});

test("account cancellation retires every outstanding code for just that owner", async t => {
  const f = fixture(t);
  const devices = [device(), device(), device(), device()];
  const codes = [];
  for (const [i, client] of devices.entries()) {
    codes.push(await f.code(await f.begin(client), i === 3 ? otherAccount : account));
  }
  const finish = i => f.finish(devices[i], codes[i]);
  assert.equal((await finish(0)).status, 200);
  const cancel = data => f.json("/internal/cancel-account", data);
  for (const body of [{}, { account_id: "" }, { account_id: account, ticket: attempt() }]) {
    assert.equal((await cancel(body)).status, 400);
  }
  assert.equal(f.registry.pending(account, f.now).length, 2);
  for (let i = 0; i < 2; i++) {
    assert.deepEqual(await (await cancel({ account_id: account })).json(), { cancelled: true });
  }
  f.restart();
  assert.equal(f.registry.pending(account, f.now).length, 0);
  for (const i of [1, 2]) assert.deepEqual(await (await finish(i)).json(), { error: "code_unavailable" });
  assert.deepEqual(await (await finish(0)).json(), { status: "registered", account_id: account });
  assert.deepEqual(await (await finish(3)).json(), { status: "registered", account_id: otherAccount });
});

test("pure transitions: only finish binds and expiry wins at the exact deadline", () => {
  const begin = { kind: "begin", now: 0, endpoint: "key", attempt: "a", ticket: "t" };
  const issued = Object.freeze(step(null, begin));
  const confirm = { kind: "confirm", now: 1, ticket: "t", account_id: account, digest: "proof" };
  assert.equal(step(null, confirm), null);
  assert.equal(step(issued, { ...confirm, ticket: "other" }), null);
  assert.equal(step(issued, { ...confirm, now: lifetime }), null);
  const challenge = Object.freeze(step(issued, confirm));
  const finish = { kind: "finish", now: 2, endpoint: "key", attempt: "a", digest: "proof" };
  assert.equal(challenge.phase, "code");
  assert.equal(challenge.deadline, 120001);
  assert.equal(step(issued, finish), null);
  const replacement = { ...confirm, account_id: otherAccount, digest: "other", now: challenge.deadline };
  assert.equal(step(challenge, { ...replacement, now: challenge.deadline - 1 }), null);
  assert.equal(step(challenge, replacement).account_id, otherAccount);
  assert.equal(step(challenge, { ...finish, now: challenge.deadline }), null);
  assert.equal(step(challenge, { ...finish, endpoint: "other" }), null);
  assert.equal(step(challenge, { ...finish, attempt: "other" }), null);
  const linked = Object.freeze(step(challenge, finish));
  assert.equal(linked.phase, "registered");
  assert.equal(linked.account_id, account);
  assert.equal(step(linked, confirm), null);
  assert.equal(step(linked, finish), null);
  assert.equal(step(linked, { ...begin, now: lifetime * 2 }), linked);
});

test("Worker retry after a lost response recovers the same ticket from durable storage", async t => {
  const db = new DatabaseSync(":memory:");
  t.after(() => db.close());
  let loseResponse = true;
  const ctx = { exports: {
    Registration: {
      getByName(name) {
        if (name !== origin) throw new Error("Wrong registry");
        const AUTH_DB = { prepare: () => ({ bind: (id, session) => ({
          first: async () => id === account && session === "active" ? { id } : null,
        }) }) };
        const object = new Registration({ storage: storage(db) }, { ...env, AUTH_DB });
        return {
          async fetch(request) {
            const result = await object.fetch(request);
            if (loseResponse) throw new Error("Lost response");
            return result;
          },
        };
      },
    },
  }};
  const client = device();
  const begin = () => worker.fetch(new Request(`${origin}/register/begin`, {
    method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify(client("begin", { issued_at: Math.floor(Date.now() / 1000) })),
  }), env, ctx);
  assert.equal((await begin()).status, 503);
  const { ticket } = db.prepare("SELECT ticket FROM attempts").get();
  loseResponse = false;
  assert.equal((await (await begin()).json()).browser_url, `${origin}/register/open#ticket=${ticket}`);
  const stub = ctx.exports.Registration.getByName(origin);
  const internal = (path, body) => stub.fetch(new Request(`${origin}/internal/${path}`, {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body),
  }));
  assert.deepEqual(await (await internal("lookup", { ticket })).json(), { endpoint: client("begin").endpoint });
  assert.equal((await internal("confirm", { ticket, account_id: account })).status, 400);
  assert.equal((await internal("confirm", { ticket, account_id: account, session_id: "old" })).status, 401);
  assert.equal((await internal("confirm", { ticket, account_id: account, session_id: "active" })).status, 200);
});

test("device proof binds operation, server, attempt, time and key; invalid requests create nothing", async t => {
  const f = fixture(t);
  const client = device();
  const proof = client("begin");
  assert.equal((await f.post("status", client("status"))).status, 404);
  for (const bad of [
    client("status"), client("begin", { server: "https://elsewhere.example.org" }),
    client("begin", { issued_at: 1799999699 }), client("begin", { issued_at: 1800000301 }),
    { ...proof, endpoint: device()("begin").endpoint }, { ...proof, attempt: attempt() },
    { ...proof, issued_at: proof.issued_at + 1 }, { ...proof, signature: "00".repeat(64) },
    { ...proof, endpoint: "01" + "00".repeat(31), signature: "01" + "00".repeat(63) },
  ]) assert.equal((await f.post("begin", bad)).status, 401);
  for (const bad of [null, {}, { ...proof, attempt: "FF".repeat(32) },
    { ...proof, extra: true }, { ...proof, signature: "00" }, { ...proof, endpoint: [proof.endpoint] },
  ]) assert.equal((await f.post("begin", bad)).status, 400);
  assert.equal((await f.request("https://other.example.org/register/begin")).status, 403);
  assert.deepEqual(f.rows(), []);
});

test("lookup is read-only, confirmation only issues a code and signed retries survive restart", async t => {
  const f = fixture(t);
  const client = device();
  const ticket = await f.begin(client);
  f.restart();
  assert.equal(await f.begin(client), ticket);
  const before = f.rows();
  const lookup = await f.lookup(ticket);
  assert.equal(lookup.status, 200);
  assert.equal(lookup.headers.get("Set-Cookie"), null);
  assert.equal(lookup.headers.get("Cache-Control"), "no-store");
  const identity = { endpoint: client("begin").endpoint };
  assert.deepEqual(await lookup.json(), identity);
  assert.deepEqual(f.rows(), before);
  assert.deepEqual(await (await f.post("status", client("status"))).json(), { status: "pending" });
  const code = await f.code(ticket);
  f.restart();
  assert.deepEqual(await (await f.lookup(ticket)).json(), identity);
  assert.equal((await f.confirm(ticket)).status, 409);
  assert.deepEqual(await (await f.post("status", client("status"))).json(), { status: "code_required" });
  assert.equal(await f.begin(client), ticket);
  const finish = client("finish", { code });
  assert.equal((await f.post("finish", finish)).status, 200);
  f.restart();
  const registered = { status: "registered", account_id: account };
  assert.deepEqual(await (await f.post("finish", finish)).json(), registered);
  assert.equal((await f.lookup(ticket)).status, 410);
  assert.equal((await f.confirm(ticket, otherAccount)).status, 410);
  assert.equal((await f.post("status", client("begin"))).status, 401);
  f.now += lifetime;
  for (const kind of ["begin", "status", "finish"]) {
    const result = await f.post(kind, client(kind, { issued_at: f.now / 1000, code: kind === "finish" ? code : undefined }));
    assert.deepEqual(await result.json(), registered);
  }
  assert.equal(f.rows().length, 1);
  assert.equal(f.rows()[0].ticket, null);
  assert.equal(f.rows()[0].digest, null);
});

test("each endpoint requires its own confirmation, even for the same Discord account", async t => {
  const f = fixture(t);
  const a = device();
  const b = device();
  const pa = await f.begin(a);
  for (const kind of ["begin", "status"]) {
    const res = await f.post(kind, b(kind, { attempt: a(kind).attempt }));
    assert.equal(res.status, 409);
    assert.deepEqual(await res.json(), { error: "attempt_taken" });
  }
  const pb = await f.begin(b);
  const ca = await f.code(pa);
  assert.deepEqual(await (await f.finish(b, ca)).json(), { error: "code_unavailable" });
  const other = b("finish", { code: ca, attempt: a("begin").attempt });
  assert.deepEqual(await (await f.post("finish", other)).json(), { error: "attempt_taken" });
  assert.equal((await f.finish(a, ca)).status, 200);
  assert.deepEqual(await (await f.post("status", b("status"))).json(), { status: "pending" });
  const cb = await f.code(pb);
  assert.equal((await f.finish(b, cb)).status, 200);
  for (const client of [a, b]) {
    const result = await f.post("begin", client("begin", { attempt: attempt() }));
    assert.deepEqual(await result.json(), { status: "registered", account_id: account });
  }
  assert.equal(f.rows().length, 2);
});

test("only the owner can remove a registered device; a fresh confirmation is required to return", async t => {
  const f = fixture(t);
  const client = device();
  const { endpoint } = client("begin");
  const list = account_id => f.json("/internal/endpoints", { account_id }).then(r => r.json()).then(r => r.endpoints);
  const remove = account_id => f.json("/internal/remove", { account_id, endpoint });
  const ticket = await f.begin(client);
  const code = await f.code(ticket);
  assert.deepEqual(await list(account), []);
  assert.equal((await remove(account)).status, 404);
  assert.equal((await f.finish(client, code)).status, 200);
  assert.deepEqual(await list(account), [endpoint]);
  assert.deepEqual(await list(otherAccount), []);
  assert.equal((await remove(otherAccount)).status, 404);
  assert.equal((await remove(null)).status, 400);
  assert.deepEqual(await (await remove(account)).json(), { removed: true });
  f.restart();
  assert.deepEqual(await list(account), []);
  assert.equal((await f.finish(client, code)).status, 404);
  assert.notEqual(await f.begin(client), ticket);
  assert.equal((await f.finish(client, code)).status, 409);
  assert.equal((await f.confirm(ticket)).status, 410);
});

test("the public Worker never forwards private, browser, wrong-method or wrong-origin requests", async () => {
  let count = 0;
  const ctx = { exports: { Registration: { getByName() { count++; } } } };
  for (const [path, method, status, from] of [
    ["/other", "POST", 404], ["/register/begin", "GET", 404], ["/register/open", "POST", 404],
    ["/register/callback", "POST", 404], ["/register/finish", "PUT", 404],
    ["/register/start", "POST", 404], ["/register/confirm", "POST", 404, origin],
    ["/internal/lookup", "POST", 404], ["/internal/confirm", "POST", 404, origin],
    ["/internal/cancel-account", "POST", 404, origin],
    ["/internal/remove", "POST", 404, origin], ["/internal/endpoints", "POST", 404],
    ["/internal/limit", "POST", 404, origin],
    ["/register/../internal/confirm", "POST", 404], ["/register/finish/extra", "POST", 404],
    ["/register/status", "POST", 403, "null"], ["https://wrong.example.org/register/begin", "POST", 403],
    [`/register/open?ticket=${attempt()}`, "GET", 404],
  ]) {
    const response = await worker.fetch(new Request(new URL(path, origin), {
      method, headers: from ? { Origin: from } : {},
    }), env, ctx);
    assert.equal(response.status, status);
    assert.match(response.headers.get("Strict-Transport-Security"), /max-age=31536000/);
    assert.match(response.headers.get("Permissions-Policy"), /camera=\(\)/);
    assert.equal(response.headers.get("Set-Cookie"), null);
  }
  assert.equal(count, 0);
});

function limiter(t, burst = { limit: async () => ({ success: true }) }) {
  const f = fixture(t);
  const config = { ...env, BETTER_AUTH_SECRET: crypto.randomUUID(), AUTH_BURST: burst };
  const ctx = { exports: { Registration: { getByName(name) {
    assert.equal(name, origin);
    return { fetch: f.request };
  } } } };
  let forwarded = 0;
  f.limit = async (path, body, ip, headers = { Origin: origin }) => {
    const request = new Request(origin + path, {
      method: body === undefined ? "GET" : "POST", headers: {
        "Content-Type": "application/json", ...headers,
        ...(ip && { "CF-Connecting-IP": ip }), "X-Forwarded-For": `192.0.2.${++forwarded}`,
      }, body: JSON.stringify(body),
    });
    return await throttle(request, config, ctx) ?? throttleMember(request, config, ctx);
  };
  f.limits = () => f.store.sql.exec("SELECT * FROM limits").toArray();
  return f;
}

const reset = "/api/auth/request-password-reset";
const login = "/api/auth/sign-in/username";
const gets = ["/api/auth/passkey/generate-authenticate-options", "/api/auth/passkey/generate-register-options",
  "/account/sessions"];

async function limited(response, seconds) {
  assert.equal(response.status, 429);
  assert.equal(response.headers.get("Retry-After"), String(seconds));
  assert.equal((await response.json()).error, "rate_limited");
}

test("foreign browser requests spend no burst credits; only OAuth navigations can return cross-site", async t => {
  let charges = 0;
  const f = limiter(t, { async limit() {
    charges++;
    return { success: true };
  } });
  const ip = "192.0.2.1";
  const callback = "/api/auth/callback/discord?code=mock&state=mock";
  const navigate = { "Sec-Fetch-Site": "cross-site", "Sec-Fetch-Mode": "navigate", "Sec-Fetch-Dest": "document" };
  const foreign = { Origin: "https://other.example.org" };
  for (const [path, body, headers] of [
    [login, { username: "river" }, foreign],
    [login, {}, { Origin: "null" }],
    [login, {}, { Origin: origin, "Sec-Fetch-Site": "same-site" }],
    [gets[0], undefined, { "Sec-Fetch-Site": "cross-site" }],
    ["/account/info", undefined, foreign],
    ["/account/endpoints", undefined, navigate],
    ["/account/sessions", undefined, { "Sec-Fetch-Site": "same-site" }],
    ["/register/confirm", {}, foreign],
    ["/register/confirm", {}, { ...navigate, Origin: origin }],
    ["/api/auth/", undefined, navigate],
    ["/api/auth/callback/other", undefined, navigate],
    ["/api/auth/callback/discord/extra", undefined, navigate],
    [callback, {}, navigate],
    [callback, undefined, { ...navigate, ...foreign }],
    [callback, undefined, { ...navigate, "Sec-Fetch-Site": "same-site" }],
    [callback, undefined, { ...navigate, "Sec-Fetch-Mode": "no-cors" }],
    ...["iframe", "frame", "embed", "object"].map(dest => [callback, undefined, { ...navigate, "Sec-Fetch-Dest": dest }]),
    [callback, undefined, { "Sec-Fetch-Site": "cross-site", "Sec-Fetch-Mode": "navigate" }],
    [callback, undefined, { "Sec-Fetch-Site": "cross-site" }],
  ]) {
    const response = await f.limit(path, body, ip, headers);
    assert.equal(response.status, 403, path);
    assert.equal((await response.json()).error, "wrong_origin");
  }
  assert.equal(charges, 0);
  assert.deepEqual(f.limits(), []);
  assert.equal(await f.limit(callback, undefined, ip, navigate), undefined);
  assert.equal(await f.limit("/api/auth/callback/google?error=access_denied&state=mock", undefined, ip, navigate), undefined);
  assert.equal(await f.limit(gets[0], undefined, ip, { "Sec-Fetch-Site": "same-origin" }), undefined);
  assert.equal(await f.limit(login, { username: "river" }, ip), undefined);
  assert.equal(charges, 4);
});

test("auth, account, native recovery and confirmation have independent bursts per IPv4 or IPv6 /64", async t => {
  const counts = new Map();
  const f = limiter(t, { async limit({ key }) {
    const n = (counts.get(key) ?? 0) + 1;
    counts.set(key, n);
    return { success: n <= 80 };
  } });
  for (const path of ["/api/auth", "/api/authentic/", "/register/open", "/register/confirm", "/account",
    "/account/reset", "/account/style.css", "/account/client.js", "/source/"]) {
    assert.equal(await f.limit(path, undefined, undefined, { "Sec-Fetch-Site": "cross-site" }), undefined);
  }
  assert.equal(counts.size, 0);
  for (const [ip, same] of [
    ["192.0.2.1", "::ffff:192.0.2.1"], ["2001:db8::1", "2001:DB8:0:0:ffff:ffff:ffff:ffff"], [undefined, "invalid"],
  ]) {
    for (let i = 0; i < 80; i++) {
      assert.equal(await f.limit(`/api/auth/callback/discord?state=${i}`, undefined, ip), undefined);
    }
    await limited(await f.limit("/api/auth/", undefined, same), 10);
    await limited(await f.limit(login, { username: "river" }, same), 10);
    await limited(await f.limit(reset, {}, same), 10);
    for (let i = 0; i < 80; i++) {
      assert.equal(await f.limit(i % 2 ? "/account/info" : "/account/endpoints", undefined, ip), undefined);
    }
    await limited(await f.limit("/account/info", {}, same), 10);
    await limited(await f.limit("/account/sessions", undefined, same), 10);
    await limited(await f.limit("/account/password", {}, same), 10);
    await limited(await f.limit("/account/recovery", {}, same), 10);
    for (let i = 0; i < 80; i++) assert.equal(await f.limit("/recovery/device", {}, ip), undefined);
    await limited(await f.limit("/recovery/device", {}, same), 10);
    await limited(await f.limit("/native/directory", {}, same), 10);
    await limited(await f.limit("/native/device", {}, same), 10);
    await limited(await f.limit("/native/admit", {}, same), 10);
    await limited(await f.limit("/native/enroll", {}, same), 10);
    await limited(await f.limit("/native/invite", {}, same), 10);
    for (let i = 0; i < 80; i++) assert.equal(await f.limit("/register/confirm", {}, ip), undefined);
    await limited(await f.limit("/register/confirm", {}, same), 10);
    const page = await f.limit("/register/confirm", {}, same, { Origin: origin, "Sec-Fetch-Mode": "navigate" });
    assert.equal(page.status, 429);
    assert.equal(page.headers.get("Retry-After"), "10");
    assert.match(await page.text(), /reopen the device request/);
  }
  assert.deepEqual(f.limits(), []);
  assert.equal(await f.limit(login, { username: "river" }, "2001:db8:0:1::2"), undefined);
  assert.equal(await f.limit("/account/info", undefined, "2001:db8:0:1::2"), undefined);
  assert.equal(await f.limit("/register/confirm", {}, "2001:db8:0:1::2"), undefined);
  assert.ok(f.limits().length);
});

for (const [path, count, seconds] of [
  ["/register/begin", 20, 600], ["/register/status", 120, 60], ["/register/finish", 30, 60],
  [login, 30, 300], [reset, 15, 900], ["/api/auth/reset-password", 15, 300],
  ["/account/password", 10, 300], ["/api/auth/sign-in/social", 30, 60], ["/api/auth/link-social", 10, 60],
  [gets[0], 30, 60], [gets[1], 15, 60], [gets[2], 30, 60],
  ["/api/auth/passkey/verify-authentication", 30, 60], ["/api/auth/passkey/verify-registration", 15, 60],
]) {
  test(`${path} enforces its address budget across restarts and expires on time`, async t => {
    const f = limiter(t);
    const call = (i, ip) => f.limit(path, gets.includes(path) ? undefined
      : { username: `river${i}`, email: `river${i}@example.org` }, ip);
    for (let i = 0; i < count; i++) assert.equal(await call(i, "192.0.2.1"), undefined);
    f.restart();
    f.now += seconds * 1000 - 1;
    const before = f.limits();
    await limited(await call(count, "::ffff:192.0.2.1"), seconds);
    assert.deepEqual(f.limits(), before);
    assert.equal(await call(count, "192.0.2.2"), undefined);
    assert.equal(f.store.alarmWrites, 1);
    f.now++;
    assert.equal(await call(count, "192.0.2.1"), undefined);
    for (const row of f.limits()) assert.match(row.key, /^[0-9a-f]{64}$/);
    await f.alarm();
    assert.ok(f.limits().length);
    await f.alarm();
    if (path === login) {
      assert.ok(f.limits().length);
      await f.alarm();
      await f.alarm();
    }
    assert.deepEqual(f.limits(), []);
  });
}

for (const [path, field, value, pair, total, seconds] of [
  [login, "username", "river", 8, 32, 300],
  [reset, "email", "river@example.org", 3, 12, 900],
]) {
  test(`${field} has separate network-pair and shared quotas with indistinguishable delays`, async t => {
    const f = limiter(t);
    const call = (ip, name = value) => f.limit(path, { [field]: name }, ip);
    for (let i = 0; i < pair; i++) assert.equal(await call(`2001:db8::${i}`), undefined);
    f.restart();
    f.now += 17000;
    await limited(await call("2001:0DB8:0:0:ffff:1::", ` ${value.toUpperCase()} `), seconds);
    assert.equal(await call("2001:db8::1", `other${value}`), undefined);
    for (let i = pair; i < total; i++) assert.equal(await call(`2001:db8:${i}::1`), undefined);
    f.now += seconds * 1000 - 17001;
    await limited(await call("192.0.2.1", value.toUpperCase()), seconds);
    f.now++;
    assert.equal(await call("192.0.2.1"), undefined);
  });
}

test("100 username attempts per day across networks, with independent short windows", async t => {
  const f = limiter(t);
  const start = f.now;
  const call = (ip, username = "river") => f.limit(login, { username }, ip);
  for (let i = 0; i < 100; i++) {
    if (i && i % 32 === 0) {
      await limited(await call("192.0.2.200"), 300);
      f.now += 300000;
      f.restart();
    }
    assert.equal(await call(`192.0.2.${i % 4}`), undefined);
  }
  await limited(await call("192.0.2.99", " River "), 86400);
  assert.equal(await call("192.0.2.99", "brook"), undefined);
  f.now = start + 86400000 - 1;
  f.restart();
  await limited(await call("2001:db8::1", "RIVER"), 86400);
  f.now++;
  assert.equal(await call("2001:db8::1"), undefined);
});

test("daily password sign-in budgets span usernames and take precedence over short limits", async t => {
  const f = limiter(t);
  const start = f.now;
  const call = (ip, i) => f.limit(login, { username: `river${i}` }, ip);
  for (let round = 0; round < 10; round++) {
    for (let i = 0; i < 30; i++) assert.equal(await call("192.0.2.1", i), undefined);
    await limited(await call("::ffff:192.0.2.1", 30), round === 9 ? 86400 : 300);
    f.now += 300000;
  }
  f.restart();
  await limited(await call("192.0.2.1", 31), 86400);
  assert.equal(await call("192.0.2.2", 31), undefined);
  f.now = start + 86400000;
  assert.equal(await call("192.0.2.1", 31), undefined);
});

test("an IPv6 /48 shares eight /64 budgets for both password sign-in windows", async t => {
  const f = limiter(t);
  const call = (subnet, i) => f.limit(login, { username: `river${subnet}_${i}` }, `2001:db8:0:${subnet}::1`);
  for (let subnet = 0; subnet < 8; subnet++) {
    for (let i = 0; i < 30; i++) assert.equal(await call(subnet, i), undefined);
    await limited(await call(subnet, 30), 300);
  }
  await limited(await call(8, 0), 300);
  await f.alarm();
  // Leave one daily credit on each /64 and two on the /48.
  f.store.sql.exec("UPDATE limits SET used = 299 WHERE used = 30");
  f.store.sql.exec("UPDATE limits SET used = 2398 WHERE used = 240");
  assert.equal(await call(0, 30), undefined);
  await limited(await call(0, 31), 86400);
  assert.equal(await call(8, 0), undefined);
  f.restart();
  await limited(await call(9, 0), 86400);
  assert.equal(await f.limit(login, { username: "river8_0" }, "2001:db8:1::1"), undefined);
});

test("a full action cannot allocate fresh network or identity keys or block a different action", async t => {
  const f = limiter(t);
  const call = i => f.limit(reset, { email: `member${i}@example.org` }, `2001:db8:${i}::1`);
  assert.equal(await call(1), undefined);
  // A fresh network and mailbox share only the action counter.
  f.store.sql.exec("UPDATE limits SET used = 10239");
  assert.equal(await call(2), undefined);
  const before = f.limits();
  f.restart();
  await limited(await call(3), 900);
  assert.deepEqual(f.limits(), before);
  assert.equal(await f.limit("/register/status", {}, "2001:db8:3::1"), undefined);
  assert.equal(f.store.alarmWrites, 2);
  await f.alarm();
  await f.alarm();
  assert.deepEqual(f.limits(), []);
  assert.equal(await call(3), undefined);
});

test("a busy origin recovers in five minutes for unrelated usernames and networks", async t => {
  const f = limiter(t);
  const call = i => f.limit(login, { username: `user${i}` }, `192.0.2.${i}`);
  assert.equal(await call(1), undefined);
  f.store.sql.exec("UPDATE limits SET used = 40960 WHERE expires <= ?", f.now + 300000);
  f.store.sql.exec("UPDATE limits SET used = 409600 WHERE expires > ?", f.now + 300000);
  const before = f.limits();
  await limited(await call(2), 300);
  assert.deepEqual(f.limits(), before);
  await f.alarm();
  f.restart();
  await limited(await call(1), 86400);
  assert.equal(await call(2), undefined);
  assert.equal(await call(3), undefined);
});

test("only new daily keys spend the short storage budget, atomically across restarts", async t => {
  const f = limiter(t);
  const call = (user, ip = "192.0.2.1") => f.limit(login, { username: user }, ip);
  const budget = () => f.registry.get("SELECT used, expires FROM daily_allocations");
  const start = f.now;
  assert.equal(await call("river"), undefined);
  assert.equal(budget().used, 2);
  f.store.sql.exec("UPDATE daily_allocations SET used = 12287");
  f.now++;
  const before = f.limits();
  await limited(await call("brook", "192.0.2.2"), 300);
  assert.deepEqual(f.limits(), before);
  assert.equal(await call("brook"), undefined);
  assert.equal(budget().used, 12288);
  assert.equal(budget().expires, start + 300000);
  f.restart();
  assert.equal(await call("river"), undefined);
  assert.equal(await f.limit("/register/status", {}, "192.0.2.2"), undefined);
  f.now = start + 299999;
  await limited(await call("river", "192.0.2.2"), 300);
  f.now++;
  assert.equal(await call("river", "2001:db8::1"), undefined);
  assert.equal(budget().used, 2);
  // Reactivation consumes capacity even if the alarm hasn't removed the rows.
  f.now = start + 86400000;
  assert.equal(await call("river"), undefined);
  assert.equal(budget().used, 2);
  assert.equal(budget().expires, f.now + 300000);
});

test("only networks active before the allocation window can use the username reserve", async t => {
  const networks = ["192.0.2.1", "192.0.2.2", "2001:db8:1::1", "2001:db8:1:1::1", "2001:db8:2::1"];
  const actions = fc.array(fc.record({ network: fc.nat(4), user: fc.nat(4) }), { maxLength: 6 });
  await fc.assert(fc.asyncProperty(fc.constantFrom(12285, 12286, 12287, 12288, 14335, 14336), actions,
    async (used, steps) => {
      const f = limiter(t);
      const signIn = (user, network) => f.limit(login, { username: `river${user}` }, networks[network]);
      for (const network of [0, 2]) assert.equal(await signIn(0, network), undefined);
      f.now += 300000;
      assert.equal(await signIn(0, 1), undefined);
      const expires = f.now + 300000;
      f.store.sql.exec("UPDATE daily_allocations SET used = ?", used);
      f.now++;
      const live = new Set(["user0", "net0", "net1", "net2", "prefix1"]);
      // Network 1 arrived exactly at the start of this window. Network 3
      // shares an older /48, while network 4 needs a new /48 too.
      for (const { user, network } of [{ user: 1, network: 4 }, ...steps]) {
        f.restart();
        const keys = [`user${user}`, `net${network}`];
        if (network >= 2) keys.push(network === 4 ? "prefix2" : "prefix1");
        const cost = keys.filter(key => !live.has(key)).length;
        const before = f.limits();
        const result = await signIn(user, network);
        if (cost && used + cost > ([0, 2].includes(network) ? 14336 : 12288)) {
          await limited(result, 300);
          assert.deepEqual(f.limits(), before);
        } else {
          assert.equal(result, undefined);
          used += cost;
          for (const key of keys) live.add(key);
        }
        const budget = f.registry.get("SELECT used, expires FROM daily_allocations");
        assert.equal(budget.used, used);
        assert.equal(budget.expires, expires);
      }
    }), {
      numRuns: 40,
      examples: [[12288, [{ network: 1, user: 1 }, { network: 3, user: 1 }, { network: 2, user: 1 }]]],
    });
});

test("a renewed /48 does not qualify an older /64 for the last reserved allocation", async t => {
  const f = limiter(t);
  const signIn = (username, ip) => f.limit(login, { username }, ip);
  const start = f.now;
  assert.equal(await signIn("river", "2001:db8::1"), undefined);
  f.now++;
  assert.equal(await signIn("river", "2001:db8:0:1::1"), undefined);
  assert.equal(await signIn("river", "192.0.2.1"), undefined);
  f.now = start + 86400000;
  assert.equal(await signIn("lake", "2001:db8:0:2::1"), undefined);
  f.store.sql.exec("UPDATE daily_allocations SET used = 14335");
  f.restart();
  await limited(await signIn("brook", "2001:db8:0:1::1"), 300);
  assert.equal(await signIn("brook", "192.0.2.1"), undefined);
  assert.equal(f.registry.get("SELECT used FROM daily_allocations").used, 14336);
  await limited(await signIn("stream", "192.0.2.1"), 300);
  assert.equal(await signIn("brook", "192.0.2.1"), undefined);
  f.now += 300000;
  assert.equal(await signIn("stream", "192.0.2.2"), undefined);
});

test("older Workers share the allocation cap but cannot draw on the reserve", async t => {
  const f = limiter(t);
  const short = Array.from({ length: 4 }, () => ({ key: attempt(), count: 10, seconds: 300 }));
  const day = () => ({ key: attempt(), count: 100, seconds: 86400 });
  const existing = day();
  const charge = () => f.json("/internal/limit", [...short, day(), existing]);
  assert.equal((await charge()).status, 204);
  f.now += 300000;
  assert.equal((await charge()).status, 204);
  f.store.sql.exec("UPDATE daily_allocations SET used = 12288");
  await limited(await charge(), 300);
});

test("mixed windows must have distinct keys and matching network scopes", async t => {
  const f = limiter(t);
  const short = Array.from({ length: 4 }, () => ({ key: attempt(), count: 10, seconds: 300 }));
  const day = { key: attempt(), count: 100, seconds: 86400 };
  const days = Array.from({ length: 4 }, () => ({ ...day, key: attempt() }));
  for (const invalid of [
    [...short, day], [...short, day, day], [...short, day, short[0]],
    [...short, day, { ...day, key: attempt(), seconds: 86401 }],
    [...short, ...days], [...short, { ...short[0], key: attempt() }, ...days.slice(0, 2)],
    [short[0], { ...short[1], seconds: 60 }], [short[0], day],
  ]) assert.equal((await f.json("/internal/limit", invalid)).status, 400);
  assert.deepEqual(f.limits(), []);
  assert.equal((await f.json("/internal/limit", [...short, ...days.slice(0, 2)])).status, 204);
});

test("missing and malformed ingress addresses share one budget regardless of forwarding headers", async t => {
  const f = limiter(t);
  for (const ip of [undefined, "bad:ip", "192.0.2.256"]) {
    assert.equal(await f.limit(reset, { email: "river@example.org" }, ip), undefined);
  }
  await limited(await f.limit(reset, { email: "river@example.org" }, ":::"), 900);
});

test("passkey options and session listings require consistent same-origin evidence before charging", async t => {
  const f = limiter(t);
  for (const path of gets) {
    for (const headers of [
      {}, { Origin: "null" }, { Referer: "invalid" }, { "Sec-Fetch-Site": "cross-site" },
      { Origin: origin, "Sec-Fetch-Site": "same-site" }, { "Sec-Fetch-Site": "none" },
      { Origin: "https://other.example", "Sec-Fetch-Site": "same-origin" },
      { Referer: `${origin}.other.example/`, "Sec-Fetch-Site": "same-origin" },
    ]) {
      const response = await f.limit(path, undefined, undefined, headers);
      assert.equal(response.status, 403);
    }
  }
  assert.deepEqual(f.limits(), []);
  for (const path of gets) {
    for (const headers of [{ Origin: origin }, { Referer: `${origin}/account` }, { "Sec-Fetch-Site": "same-origin" }]) {
      assert.equal(await f.limit(path, undefined, undefined, headers), undefined);
    }
  }
});

test("IPv6 pair budgets follow the high 64 bits, including when :: crosses the boundary", async t => {
  const f = limiter(t);
  const words = n => fc.array(fc.oneof(fc.constant(0), fc.nat(65535)), { minLength: n, maxLength: n });
  await fc.assert(fc.asyncProperty(words(4), words(4), async (network, host) => {
    fc.pre(network.some(Boolean) || host[0] || host[1] !== 65535); // Exclude IPv4-mapped addresses.
    f.now += 900000;
    const ip = [...network, ...host].map(n => n.toString(16).padStart(4, "0")).join(":");
    const prefix = network.map(n => n.toString(16)).join(":");
    const call = ip => f.limit(reset, { email: "river@example.org" }, ip);
    for (const address of [ip.toUpperCase(), `${prefix}::1`, `${prefix}:ffff:1:2:3`]) {
      assert.equal(await call(address), undefined);
    }
    await limited(await call(`${prefix}::`), 900);
    const other = [...network.slice(0, 3), network[3] ^ 1].map(n => n.toString(16)).join(":");
    assert.equal(await call(`${other}::1`), undefined);
  }));
});

test("mixed windows bound admissions and storage across arbitrary requests and restarts", t => {
  const f = fixture(t);
  const request = fc.record({
    network: fc.oneof(fc.constant(0), fc.nat(100)), user: fc.oneof(fc.constant(0), fc.nat(100)),
    restart: fc.boolean(),
  });
  const bucket = (key, count, seconds = 60) => ({ key, count, seconds });
  const charge = ({ network, user }) => f.registry.charge([
    bucket("action", 12), bucket(`network:${network}`, 6), bucket(`prefix:${network % 2}`, 10),
    bucket(`pair:${network}:${user}`, 2), bucket(`user:${user}`, 5),
  ], [
    bucket(`daily:${user}`, 8, 86400),
    bucket(`daily-network:${network}`, 9, 86400), bucket(`daily-prefix:${network % 2}`, 16, 86400),
  ], f.now);
  const burst = fc.array(request, { minLength: 15, maxLength: 25 });
  fc.assert(fc.property(fc.array(burst, { minLength: 3, maxLength: 5 }), bursts => {
    f.now += 86400000;
    const today = [];
    const dailyFull = r => today.filter(a => a.user === r.user).length >= 8
      || today.filter(a => a.network === r.network).length >= 9
      || today.filter(a => a.network % 2 === r.network % 2).length >= 16;
    for (const requests of bursts) {
      const accepted = [];
      let refused;
      for (const r of requests) {
        if (r.restart) f.restart();
        const retry = charge(r);
        const local = accepted.filter(a => a.network === r.network);
        const shortFull = accepted.length >= 12 || local.length >= 6
          || accepted.filter(a => a.network % 2 === r.network % 2).length >= 10
          || local.filter(a => a.user === r.user).length >= 2
          || accepted.filter(a => a.user === r.user).length >= 5;
        assert.equal(retry, dailyFull(r) ? 86400 : shortFull ? 60 : 0);
        if (retry) {
          refused ??= r;
          continue;
        }
        accepted.push(r);
        today.push(r);
      }
      assert.ok(accepted.length <= 12);
      assert.ok(today.length >= 2 && today.length <= 2 * 16);
      // Bursts are aligned: only the current minute and day can have live rows.
      assert.ok(f.registry.get("SELECT count(*) AS n FROM limits").n <= 1 + 4 * accepted.length + 3 * today.length);
      f.now += 59999;
      assert.equal(charge(refused), dailyFull(refused) ? 86400 : 60);
      f.now++;
    }
    f.now += 86400000;
    assert.equal(charge(bursts[0][0]), 0);
  }));
});

function seedBacklog(f, n) {
  f.store.sql.exec(`
    WITH RECURSIVE old(i) AS (VALUES (1) UNION ALL SELECT i+1 FROM old WHERE i < ?)
    INSERT INTO limits SELECT 'old:' || i, 1, ? FROM old
  `, n, f.now + 1);
}

test("staggered charges match independent fixed windows despite delayed alarms and backlog", async t => {
  const action = fc.record({
    elapsed: fc.constantFrom(0, 0, 0, 1, 1, 1001, 59999, 60000, 86399999, 86400000),
    kind: fc.oneof({ weight: 8, arbitrary: fc.constant("charge") }, fc.constant("restart"), fc.constant("alarm")),
    network: fc.nat(2), user: fc.nat(2),
  });
  const bucket = (key, count, seconds = 60) => ({ key, count, seconds });
  await fc.assert(fc.asyncProperty(fc.integer({ min: 2100, max: 4096 }),
    fc.array(action, { minLength: 80, maxLength: 150 }), async (backlog, actions) => {
      const f = fixture(t);
      seedBacklog(f, backlog);
      const oldest = ++f.now;
      await f.registry.schedule();
      // The reference forgets expired keys immediately, regardless of physical cleanup.
      const live = new Map();
      for (const { elapsed, kind, network, user } of actions) {
        f.now += elapsed;
        for (const [key, row] of live) if (row.expires <= f.now) live.delete(key);
        if (kind === "alarm") {
          if (f.store.due != null && f.store.due <= f.now) {
            await f.alarm();
            backlog = Math.max(0, backlog - 1024);
          }
        } else {
          if (kind === "restart") f.restart();
          const short = [bucket("action", 4), bucket(`network:${network}`, 2),
            bucket(`pair:${network}:${user}`, 1), bucket(`user:${user}`, 2)];
          const daily = [bucket(`day:${user}`, 3, 86400), bucket(`day-network:${network}`, 4, 86400)];
          const buckets = [...short, ...daily];
          let retry = 0;
          for (const { key, count, seconds } of buckets) {
            if (live.get(key)?.used >= count) retry = Math.max(retry, seconds);
          }
          assert.equal(f.registry.charge(short, daily, f.now), retry);
          await f.registry.schedule();
          if (!retry) {
            backlog = Math.max(0, backlog - 64);
            for (const { key, seconds } of buckets) {
              if (!live.has(key)) live.set(key, { used: 0, expires: f.now + seconds * 1000 });
              live.get(key).used++;
            }
          }
        }
        const rows = f.store.sql.exec("SELECT * FROM limits WHERE expires > ?", f.now).toArray();
        assert.deepEqual(new Map(rows.map(({ key, used, expires }) => [key, { used, expires }])), live);
        assert.equal(f.registry.get("SELECT count(*) AS n FROM limits WHERE expires = ?", oldest).n, backlog);
        assert.equal(f.store.due, f.registry.get("SELECT min(expires) AS next FROM limits").next);
      }
    }), { numRuns: 40 });
});

test("expired counters drain in bounded batches without changing fixed windows", async t => {
  const bucket = (id, seconds, count) => ({ key: id.toString(16).padStart(64, "0"), count, seconds });
  const signIn = [300, 300, 300, 300, 86400, 86400].map((seconds, i) => bucket(i, seconds, 2));
  const other = [bucket(6, 60, 1), bucket(7, 60, 1)];
  await fc.assert(fc.asyncProperty(fc.integer({ min: 2100, max: 4096 }), fc.nat(5), async (n, blocked) => {
    const f = fixture(t);
    const charge = buckets => f.json("/internal/limit", buckets);
    const size = () => f.registry.get("SELECT count(*) AS n FROM limits").n;
    assert.equal((await charge(signIn)).status, 204);
    assert.equal((await charge(signIn)).status, 204);
    // Put all the sign-in keys behind several batches of older counters.
    seedBacklog(f, n);
    f.now += 86400000;
    // One independently started window has a millisecond left.
    const full = signIn[blocked];
    f.store.sql.exec("UPDATE limits SET expires = ? WHERE key = ?", f.now + 1, full.key);
    f.restart();
    const before = size();
    await limited(await charge(signIn), full.seconds);
    assert.equal(size(), before);
    assert.equal((await charge(other)).status, 204);
    assert.ok(size() < before && size() >= before - 64);
    await limited(await charge(signIn), full.seconds);
    f.now++;
    const renewed = f.now;
    const remaining = size();
    assert.equal((await charge(signIn)).status, 204);
    assert.ok(size() < remaining && size() >= remaining - 64);
    f.restart();
    while (size() > signIn.length + other.length) {
      assert.ok(f.store.due != null && f.store.due <= f.now);
      const previous = size();
      await f.alarm();
      assert.ok(size() < previous && size() >= previous - 1024);
    }
    await limited(await charge(other), 60);
    f.now++;
    assert.equal((await charge(signIn)).status, 204);
    await limited(await charge(signIn), 86400);
    assert.equal(f.store.due, renewed - 1 + 60000);
    await f.alarm();
    assert.equal(f.store.due, renewed + 300000);
    await f.alarm();
    assert.equal(f.store.due, renewed + 86400000);
    await f.alarm();
    assert.equal(size(), 0);
    assert.equal(f.store.due, null);
  }), { numRuns: 20 });
});

test("finish binds eight ASCII digits and charges only verified guesses; fifth failure burns the code", async t => {
  const f = fixture(t);
  const client = device();
  const ticket = await f.begin(client);
  const code = await f.code(ticket);
  const wrong = code === "00000000" ? "00000001" : "00000000";
  for (const bad of [undefined, 12345678, "1234567", "123456789", "12345678\n", "１２３４５６７８"]) {
    assert.equal((await f.finish(client, bad)).status, 400);
  }
  const altered = { ...client("finish", { code }), code: wrong };
  assert.equal((await f.post("finish", altered)).status, 401);
  const replay = { ...client("status"), code };
  assert.equal((await f.post("finish", replay)).status, 401);
  for (let i = 1; i <= 5; i++) {
    f.restart();
    const result = await f.finish(client, wrong);
    assert.equal(result.status, 409);
    assert.deepEqual(await result.json(), { error: i === 5 ? "code_exhausted" : "invalid_code" });
    if (i < 5) assert.equal((await f.confirm(ticket, otherAccount)).status, 409);
  }
  assert.deepEqual(await (await f.finish(client, code)).json(), { error: "code_unavailable" });
  assert.deepEqual(await (await f.post("status", client("status"))).json(), { status: "retry" });
  const fresh = await f.code(ticket);
  for (let i = 0; i < 4; i++) {
    assert.equal((await f.finish(client, fresh === "00000000" ? "00000001" : "00000000")).status, 409);
  }
  assert.equal((await f.finish(client, fresh)).status, 200);
});

test("racing confirmations issue one code and cannot replace the winning identity", async t => {
  const f = fixture(t);
  const client = device();
  const ticket = await f.begin(client);
  const ids = [account, otherAccount];
  const results = await Promise.all(ids.map(id => f.confirm(ticket, id)));
  assert.deepEqual(results.map(result => result.status).sort(), [200, 409]);
  const winner = results.findIndex(result => result.ok);
  const code = (await results[winner].text()).match(/<code>([0-9]{8})<\/code>/)[1];
  assert.doesNotMatch(await results[1 - winner].text(), /[0-9]{8}/);
  assert.deepEqual(await (await f.finish(client, code)).json(), {
    status: "registered", account_id: ids[winner],
  });
});

test("code deadline never exceeds two minutes or the original flow lifetime", async t => {
  const f = fixture(t);
  const client = device();
  const ticket = await f.begin(client);
  const start = f.now;
  const code = await f.code(ticket);
  f.now += codeLifetime;
  assert.deepEqual(await (await f.finish(client, code)).json(), { error: "code_unavailable" });
  f.now = start + lifetime - 1000;
  const last = await f.code(ticket);
  assert.equal(f.store.due, start + lifetime);
  f.now += 1000;
  assert.deepEqual(await (await f.finish(client, last)).json(), { error: "unknown_attempt" });
});

test("alarms clear idle codes then prune unregistered attempts, preserving completed links", async t => {
  const f = fixture(t);
  const a = device();
  const b = device();
  const start = f.now;
  await f.code(await f.begin(a));
  const code = await f.code(await f.begin(b));
  assert.equal((await f.finish(b, code)).status, 200);
  f.restart();
  assert.equal(f.store.due, start + codeLifetime);
  await f.alarm();
  assert.equal(f.store.due, start + lifetime);
  const pending = f.rows().find(row => row.phase === "retry");
  assert.equal(pending.account_id, null);
  assert.equal(pending.digest, null);
  await f.alarm();
  assert.equal(f.store.due, null);
  assert.deepEqual(f.rows().map(row => row.phase), ["registered"]);
});

test("4096 pending attempts allow retries and completion but reject new attempts without eviction", async t => {
  const f = fixture(t);
  const a = device();
  const b = device();
  const ticket = await f.begin(a);
  f.store.sql.exec(`
    WITH RECURSIVE entries(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM entries WHERE i < 4095)
    INSERT INTO attempts (attempt, endpoint, phase, expires)
      SELECT 'id-'||i, 'key-'||i, 'pending', ? FROM entries
  `, f.now + lifetime);
  const response = await f.post("begin", b("begin"));
  assert.equal(response.status, 503);
  assert.deepEqual(await response.json(), { error: "overloaded" });
  assert.equal(f.rows().length, 4096);
  assert.equal(await f.begin(a), ticket);
  const code = await f.code(ticket);
  assert.equal((await f.finish(a, code)).status, 200);
  await f.begin(b);
  assert.equal(f.rows().length, 4097);
});

test("a revoked browser cannot issue a code before, during or after the registry's session check", async t => {
  const f = fixture(t);
  const ticket = await f.begin(device());
  const cancel = account_id => f.json("/internal/cancel-account", { account_id });
  const read = Promise.withResolvers();
  const resume = Promise.withResolvers();
  f.authorize = (id, session) => {
    assert.equal(id, account);
    assert.equal(session, "session");
    read.resolve();
    return resume.promise;
  };
  const issuing = f.confirm(ticket);
  await read.promise;
  assert.ok((await cancel(account)).ok);
  resume.resolve({ id: account });
  assert.equal((await issuing).status, 401);
  assert.equal(f.registry.pending(account, f.now).length, 0);
  f.restart();
  f.authorize = async () => null;
  assert.equal((await f.confirm(ticket)).status, 401);
  f.authorize = async () => {
    await cancel(otherAccount);
    return { id: account };
  };
  assert.ok((await f.confirm(ticket)).ok);
  assert.equal(f.registry.pending(account, f.now).length, 1);
  await cancel(account);
  assert.equal(f.registry.pending(account, f.now).length, 0);
});

test("private routes reject invalid tickets, malformed account IDs and unexpected inputs", async t => {
  const f = fixture(t);
  const client = device();
  const ticket = await f.begin(client);
  const before = f.rows();
  for (const id of [null, 1234, "", " a", "1.2", "💡", "x".repeat(129)]) {
    assert.equal((await f.confirm(ticket, id)).status, 400);
  }
  assert.equal((await f.json("/internal/confirm", { ticket })).status, 400);
  assert.equal((await f.json("/internal/confirm", { ticket, account_id: account, code: "12345678" })).status, 400);
  assert.equal((await f.json("/internal/lookup", { ticket, account_id: account })).status, 400);
  for (const path of ["/internal/lookup", "/internal/confirm"]) {
    assert.equal((await f.request(origin + path)).status, 404);
    assert.equal((await f.json(path, { ticket: "FF".repeat(32) })).status, 400);
    assert.equal((await f.request(origin + path, { method: "POST", body: "{}" })).status, 400);
  }
  assert.equal((await f.lookup(attempt())).status, 410);
  assert.equal((await f.confirm(attempt())).status, 410);
  assert.deepEqual(f.rows(), before);
});

test("expiry is enforced without alarm delivery or any intervening device requests", async t => {
  const f = fixture(t);
  const client = device();
  const ticket = await f.begin(client);
  await f.code(ticket);
  f.now += codeLifetime - 1;
  assert.equal((await f.confirm(ticket, otherAccount)).status, 409);
  f.now++;
  await f.code(ticket, otherAccount);
  f.now += lifetime - codeLifetime;
  assert.equal((await f.lookup(ticket)).status, 410);
  assert.equal((await f.confirm(ticket)).status, 410);
  assert.notEqual(await f.begin(client), ticket);
  assert.equal((await f.confirm(ticket)).status, 410);
  assert.equal(f.rows().length, 1);
});
