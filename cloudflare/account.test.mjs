import assert from "node:assert/strict";
import { migrations, recoverySchema } from "./tests/migrations.mjs";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";
import { hashPassword } from "better-auth/crypto";
import fc from "fast-check";
import { routeAccount } from "./account.mjs";
import { createAuth } from "./auth.mjs";

const origin = "https://auth.example.org";
const env = { PUBLIC_ORIGIN: origin };
const endpoint = "12".repeat(32);
const user = { id: "member", discordId: "123" };

function registry(fetch) {
  return { exports: { Registration: {
    getByName(name) {
      assert.equal(name, origin);
      return { fetch };
    },
  } } };
}

test("only a recently authenticated member may request a device code, always for their own identity", async () => {
  await fc.assert(fc.asyncProperty(
    fc.boolean(), fc.boolean(), fc.boolean(), fc.boolean(), fc.boolean(),
    fc.string({ maxLength: 64 }), fc.integer({ min: 1, max: 99999999 }),
    async (signedIn, fresh, admitted, sameOrigin, validTicket, supplied, id) => {
      const ticket = validTicket ? "ac".repeat(32) : "!" + supplied;
      const user = { id: `account-${id}`, discordId: admitted ? String(id) : null };
      const auth = { api: { getSession: async () => signedIn ? {
        user, session: { id: "live-session", createdAt: fresh ? new Date() : new Date(0) },
      } : null } };
      const calls = [];
      const ctx = registry(async request => {
        calls.push([request.url, await request.json()]);
        return new Response("ok");
      });
      const request = new Request(`${origin}/register/confirm`, {
        method: "POST", headers: { Origin: sameOrigin ? origin : "https://other.example" },
        body: new URLSearchParams({ ticket, account_id: supplied, session_id: supplied }),
      });
      const response = await routeAccount(request, env, ctx, auth);
      const allowed = signedIn && fresh && admitted && sameOrigin && validTicket;
      assert.equal(response.ok, allowed);
      assert.deepEqual(calls, allowed ? [
        [`${origin}/internal/confirm`, { ticket, account_id: user.id, session_id: "live-session" }],
      ] : []);
    },
  ), { numRuns: 200 });
});

test("a failed confirmation returns a recovery page without exposing internal errors", async () => {
  const auth = { api: { getSession: async () => ({ user, session: { createdAt: new Date() } }) } };
  const request = new Request(`${origin}/register/confirm`, {
    method: "POST", headers: { Origin: origin }, body: new URLSearchParams({ ticket: "ab".repeat(32) }),
  });
  const result = await routeAccount(request, env, registry(async () => {
    throw new Error("internal details");
  }), auth);
  assert.equal(result.status, 503);
  const html = await result.text();
  assert.match(html, /Check the device status in Lalia/);
  assert.doesNotMatch(html, /internal details/);
});

test("only same-origin POSTs by fresh members can change backups, sessions or endpoints", async () => {
  const mutations = [
    "/account/unlink-google", "/account/remove-endpoint", "/account/revoke-session", "/account/cancel-code",
    "/api/auth/passkey/delete-passkey", "/api/auth/revoke-sessions",
  ];
  const other = "https://other.example";
  await fc.assert(fc.asyncProperty(
    fc.constantFrom(...mutations, "/api/auth/unlink-account", "/api/auth/get-access-token",
      "/api/auth/account/remove-endpoint", "/internal/remove"),
    fc.constantFrom("POST", "GET", "DELETE", "PATCH"),
    fc.constantFrom("fresh", "stale", "signed out", "no Discord", "invalid date"),
    fc.constantFrom(origin, other, null), fc.constantFrom(origin, other),
    async (path, method, state, from, target) => {
      const calls = [];
      const success = () => {
        calls.push(path);
        return Response.json({ status: true, removed: true, cancelled: true });
      };
      const adapter = { deleteMany() { calls.push(path); return 1; } };
      const auth = { handler: success, $context: { adapter }, api: {
        getSession: async () => state === "signed out" ? null : {
          user: state === "no Discord" ? { id: user.id } : user,
          session: { createdAt: state === "invalid date" ? "invalid"
            : new Date(Date.now() - (state === "stale" ? 600_000 : 0)) },
        },
        listUserAccounts: async () => [{ id: "link", providerId: "google" }],
        unlinkAccount: success,
      } };
      const request = new Request(target + path, {
        method, headers: { "Content-Type": "application/json", ...(from && { Origin: from }) },
        body: method === "POST" ? JSON.stringify({
          id: "link", endpoint, confirmation: "cd".repeat(32), account_id: "unrelated",
        }) : undefined,
      });
      const cancellations = [];
      const result = await routeAccount(request, env, registry(async request => {
        if (request.url === `${origin}/internal/cancel-account`) cancellations.push(await request.json());
        return success();
      }), auth);
      const allowed = mutations.includes(path) && method === "POST" && from === origin
        && target === origin && state === "fresh";
      assert.equal(result.ok, allowed);
      assert.equal(calls.length > 0, allowed);
      const retiresCodes = allowed && !["/account/remove-endpoint", "/account/cancel-code"].includes(path);
      assert.deepEqual(cancellations, retiresCodes ? [{ account_id: user.id }] : []);
    },
  ), { numRuns: 250, examples: mutations.flatMap(path => [
    [path, "POST", "fresh", origin, origin],
    [path, "POST", "stale", origin, origin],
    [path, "POST", "signed out", origin, origin],
    [path, "POST", "no Discord", origin, origin],
    [path, "POST", "fresh", null, origin],
    [path, "POST", "fresh", other, origin],
    [path, "GET", "fresh", origin, origin],
  ]) });
});

test("only authorized requests spend member budgets, before the protected operation", async () => {
  const config = { ...env, BETTER_AUTH_SECRET: crypto.randomUUID() };
  for (const [path, body] of [
    ["/account/sessions"], ["/account/password", {}], ["/api/auth/link-social", { provider: "google" }],
    ["/api/auth/passkey/generate-register-options"], ["/api/auth/passkey/verify-registration", {}],
  ]) {
    for (const state of ["anonymous", "suspended", "stale", "fresh"]) {
      const session = state === "anonymous" ? null : {
        user: { ...user, suspended: state === "suspended" },
        session: { createdAt: state === "stale" ? new Date(0) : new Date() },
      };
      const auth = { api: { getSession: async () => session } };
      let charges = 0;
      const ctx = registry(async url => {
        assert.equal(url, `${origin}/internal/limit`);
        charges++;
        return new Response(null, { status: 429 });
      });
      const response = await routeAccount(new Request(origin + path, {
        method: body ? "POST" : "GET", headers: { Origin: origin, "Content-Type": "application/json" },
        body: JSON.stringify(body),
      }), config, ctx, auth);
      const authorized = state === "fresh" || (state === "stale" && path === "/account/sessions");
      assert.equal(response.status, authorized ? 429 : 401, `${state} ${path}`);
      assert.equal(charges, authorized ? 1 : 0);
    }
  }
});

test("account details project only display fields and distinguish stale sessions", async () => {
  const createdAt = "2026-01-01T00:00:00.000Z";
  const link = { id: "link", accountId: "subject", createdAt };
  const key = { id: "key", name: "Laptop", createdAt };
  const api = {
    getSession: async () => ({ user, session: { createdAt: new Date(0) } }),
    listUserAccounts: async () => [
      { providerId: "discord", accessToken: "secret" },
      { ...link, providerId: "google", refreshToken: "secret", idToken: "secret" },
    ],
    listPasskeys: async () => [{ ...key, credentialID: "secret", publicKey: "secret" }],
  };
  const response = await routeAccount(new Request(`${origin}/account/info`), env, {}, { api });
  assert.deepEqual(await response.json(), {
    google: false, mail: false, fresh: false, canReplacePassword: false, user: { discordId: user.discordId },
    providers: ["discord", "google"], googleAccounts: [link], passkeys: [key],
  });
});

test("endpoint listing and removal use the session account and check the registry result", async () => {
  const calls = [];
  const ctx = registry(async request => {
    assert.equal(request.method, "POST");
    calls.push([request.url, await request.json()]);
    if (calls.length === 1) return Response.json({ endpoints: [endpoint], private: true });
    return Response.json({ removed: calls.length === 2 });
  });
  const list = "/account/endpoints";
  const remove = "/account/remove-endpoint";
  let session = null;
  const route = (path, body) => routeAccount(new Request(origin + path, {
    method: body ? "POST" : "GET", headers: { Origin: origin }, body: JSON.stringify(body),
  }), env, ctx, { api: { getSession: async () => session } });
  assert.equal((await route(list)).status, 401);
  session = { user, session: { createdAt: new Date(0) } };
  assert.deepEqual(await (await route(list + "?account_id=other")).json(), { endpoints: [endpoint], pending: [] });
  assert.equal((await route(remove, { endpoint })).status, 401);
  session.session.createdAt = new Date();
  assert.equal((await route(remove, { endpoint: "bad" })).status, 400);
  assert.deepEqual(await (await route(remove, { endpoint, account_id: "other" })).json(), { removed: true });
  const failure = await route(remove, { endpoint });
  assert.equal(failure.ok, false);
  assert.match((await failure.json()).message, /Reload/);
  assert.deepEqual(calls, [
    [`${origin}/internal/endpoints`, { account_id: user.id }],
    [`${origin}/internal/remove`, { account_id: user.id, endpoint }],
    [`${origin}/internal/remove`, { account_id: user.id, endpoint }],
  ]);
});

async function accounts(t, cancel = () => Response.json({ cancelled: true })) {
  const db = new DatabaseSync(":memory:");
  t.after(() => db.close());
  db.exec(migrations.join("\n"));
  const settings = {
    ...env, EMAIL: {}, RESET_FROM: "test@example.org",
    BETTER_AUTH_SECRET: crypto.randomUUID(), DISCORD_CLIENT_ID: "discord",
    DISCORD_CLIENT_SECRET: "secret", DISCORD_GUILD_ID: "123", DISCORD_ROLE_ID: "234",
  };
  const auth = createAuth(settings, db);
  const password = "local test password";
  const hash = await hashPassword(password);
  const now = new Date().toISOString();
  for (const [id, discord] of [["alice", "111"], ["bob", "222"]]) {
    db.prepare(`INSERT INTO user (id, name, email, emailVerified, username, discordId, createdAt, updatedAt)
      VALUES (?, ?, ?, 1, ?, ?, ?, ?)`).run(id, id, `${id}@example.org`, id, discord, now, now);
    for (const provider of ["credential", "discord", "google"]) {
      db.prepare(`INSERT INTO account (id, accountId, providerId, userId, password, createdAt, updatedAt)
        VALUES (?, ?, ?, ?, ?, ?, ?)`).run(`${id}-${provider}`, provider === "discord" ? discord : id,
        provider, id, provider === "credential" ? hash : null, now, now);
    }
    db.prepare(`INSERT INTO passkey (id, name, publicKey, userId, credentialID, counter, deviceType, backedUp)
      VALUES (?, 'Phone', 'key', ?, ?, 0, 'singleDevice', 0)`).run(`${id}-key`, id, id);
  }
  const cancellations = [];
  const ctx = registry(async request => {
    if (request === `${origin}/internal/limit`) return new Response(null, { status: 204 });
    cancellations.push([request.url, await request.json()]);
    return cancel();
  });
  const route = (cookie, path, body, from = origin) => routeAccount(new Request(origin + path, {
    method: body ? "POST" : "GET",
    headers: { Origin: from, Cookie: cookie, "Content-Type": "application/json",
      "User-Agent": "Private details (Android) Firefox/123" },
    body: JSON.stringify(body),
  }), settings, ctx, auth);
  async function login(username) {
    const response = await route("", "/api/auth/sign-in/username", { username, password });
    assert.equal(response.status, 200);
    return response.headers.getSetCookie().map(c => c.split(";")[0]).join("; ");
  }
  const info = async cookie => (await route(cookie, "/account/info")).json();
  return { db, route, login, info, cancellations, settings, ctx };
}

test("only a fresh Discord session can send recovery evidence to its account object", async t => {
  const { db, route, login, info, settings, ctx } = await accounts(t);
  const path = "/account/recovery";
  const alice = await login("alice");
  const challenge = { kind: "challenge" };
  assert.equal((await route(alice, path, challenge)).status, 404);
  assert.equal((await info(alice)).recoveryService, undefined);
  assert.deepEqual(db.prepare("SELECT name FROM sqlite_schema WHERE name LIKE 'recovery_%'").all(), []);
  db.exec(recoverySchema);
  const { privateKey, publicKey } = await crypto.subtle.generateKey("Ed25519", true, ["sign", "verify"]);
  settings.RECOVERY_SERVICE = new Uint8Array(await crypto.subtle.exportKey("raw", publicKey)).toHex();
  settings.RECOVERY_SIGNING_KEY = new Uint8Array(await crypto.subtle.exportKey("pkcs8", privateKey)).toHex();
  settings.AUTH_DB = db;
  const network = "ab".repeat(32);
  const account = "cd".repeat(32);
  const upload = { kind: "advance", network, account, membership: network, proof: { directory: {} } };
  const calls = [];
  ctx.exports.Recovery = { getByName(name) {
    assert.equal(name, `${origin}:${network}:${account}`);
    return { async fetch(request) {
      assert.equal(request.url, origin + "/internal/recovery");
      assert.equal(request.headers.has("Cookie"), false);
      calls.push(await request.json());
      return Response.json(true);
    } };
  } };
  assert.equal((await route("", path, challenge)).status, 401);
  assert.equal((await info(alice)).recoveryFresh, false);
  assert.equal((await route(alice, path, challenge)).status, 401);
  const { id } = db.prepare("UPDATE session SET discordSignIn = 1 WHERE userId = 'alice' RETURNING id").get();
  assert.equal((await info(alice)).recoveryFresh, true);
  const issued = await route(alice, path, challenge);
  assert.equal(issued.status, 200);
  assert.equal((await issued.json()).service, settings.RECOVERY_SERVICE);
  for (const extra of [{ login: {} }, { now: 1 }, { authorization: {} }, { user: {} }]) {
    assert.equal((await route(alice, path, { ...upload, ...extra })).status, 400);
  }
  assert.equal((await route(alice, path + "?account=x", upload)).status, 400);
  assert.equal((await route(alice, path, upload, "https://other.example")).status, 403);
  const large = { ...upload, proof: { directory: "a".repeat(11 * 1024 * 1024) } };
  assert.equal((await route(alice, path, large)).status, 400);
  const room = 11 * 1024 * 1024 - JSON.stringify({ ...upload, proof: { directory: "" } }).length;
  large.proof.directory = "b".repeat(room - 1);
  assert.equal((await route(alice, path, large)).status, 200);
  assert.deepEqual(calls.pop().body, large);
  assert.equal((await route(alice, path, upload)).status, 200);
  db.exec("UPDATE session SET createdAt = datetime('now', '-11 minutes')");
  assert.equal((await route(alice, path, upload)).status, 401);
  assert.deepEqual(calls, [{ body: upload, login: {
    user: { id: "alice", discordId: "111" }, session: { id, userId: "alice" },
  } }]);
});

const aliceCodes = [`${origin}/internal/cancel-account`, { account_id: "alice" }];

test("members can see active browser sessions and end only another session of their own by row ID", async t => {
  const { db, route, login, info, cancellations } = await accounts(t);
  const alice = await login("alice");
  const second = await login("alice");
  const third = await login("alice");
  const bob = await login("bob");
  const list = async cookie => (await (await route(cookie, "/account/sessions?userId=bob")).json()).sessions;
  const current = async cookie => (await list(cookie)).find(row => row.current).id;
  const revoke = id => route(alice, "/account/revoke-session", { id, userId: "bob" });
  assert.equal((await route("", "/account/sessions")).status, 401);
  assert.equal((await route(alice, "/api/auth/list-sessions")).status, 404);
  assert.equal((await route(alice, "/api/auth/revoke-session", {})).status, 404);
  const firstId = await current(alice);
  const secondId = await current(second);
  const thirdId = await current(third);
  const otherId = await current(bob);
  const rows = await list(alice);
  assert.deepEqual(rows.map(row => row.id).sort(), [firstId, secondId, thirdId].sort());
  for (const row of rows) {
    const { createdAt } = db.prepare("SELECT createdAt FROM session WHERE id = ?").get(row.id);
    assert.deepEqual(row, { id: row.id, createdAt, current: row.id === firstId, browser: "Firefox on Android" });
  }
  db.prepare("UPDATE session SET createdAt = ? WHERE id = ?").run(new Date(0).toISOString(), thirdId);
  assert.equal((await list(third)).length, 3);
  assert.equal((await route(third, "/account/revoke-session", { id: firstId })).status, 401);
  assert.equal((await route(third, "/account/password", {})).status, 401);
  const token = db.prepare("SELECT token FROM session WHERE id = ?").get(secondId).token;
  for (const id of [null, {}, "", firstId, otherId, token]) assert.equal((await revoke(id)).status, 404);
  assert.deepEqual(cancellations, []);
  assert.deepEqual(await (await revoke(secondId)).json(), { removed: true });
  assert.equal((await revoke(secondId)).status, 404);
  assert.equal((await info(second)).user, undefined);
  assert.equal(await current(third), thirdId);
  db.prepare("UPDATE session SET expiresAt = ? WHERE id = ?").run(new Date(0).toISOString(), thirdId);
  assert.equal((await revoke(thirdId)).status, 404);
  assert.equal((await list(alice)).length, 1);
  assert.equal(await current(alice), firstId);
  assert.equal(await current(bob), otherId);
  assert.deepEqual(cancellations, [aliceCodes]);
});

test("the session view is bounded but signing out all also ends omitted sessions", async t => {
  const { db, route, login, info, cancellations } = await accounts(t);
  const alice = await login("alice");
  const bob = await login("bob");
  const list = async () => (await route(alice, "/account/sessions?limit=-1")).json();
  const insert = db.prepare(`INSERT INTO session (id, token, userId, expiresAt, createdAt, updatedAt)
    SELECT ?, ?, userId, expiresAt, ?, updatedAt FROM session WHERE userId = 'alice' LIMIT 1`);
  for (let i = 1; i <= 99; i++) insert.run(`older-${i}`, `secret-${i}`, new Date(i).toISOString());
  const full = await list();
  assert.equal(full.sessions.length, 100);
  assert.equal(full.hasMore, false);
  insert.run("oldest", "secret-oldest", new Date(0).toISOString());
  const truncated = await list();
  assert.equal(truncated.hasMore, true);
  assert.deepEqual(truncated.sessions, full.sessions);
  assert.equal((await route(alice, "/api/auth/revoke-sessions", { account_id: "bob" })).status, 200);
  assert.equal(db.prepare("SELECT count(*) AS n FROM session WHERE userId = 'alice'").get().n, 0);
  assert.ok((await info(bob)).user);
  assert.deepEqual(cancellations, [aliceCodes]);
});

test("a registry failure after sign-out all reports partial success and clears cookies", async t => {
  const { route, login, info, cancellations } = await accounts(t, () => { throw new Error("private details"); });
  const alice = await login("alice");
  const response = await route(alice, "/api/auth/revoke-sessions", {});
  assert.equal(response.status, 409);
  assert.match(response.headers.get("Set-Cookie"), /Max-Age=0/);
  const result = await response.json();
  assert.equal(result.committed, true);
  assert.equal(result.error, "codes_not_cancelled");
  assert.match(result.message, /All sessions signed out.*Pending device codes/);
  assert.doesNotMatch(result.message, /private details/);
  assert.equal((await info(alice)).user, undefined);
  assert.deepEqual(cancellations, [aliceCodes]);
});

test("a saved sign-in change with failed session revocation prompts a separate sign-out", async t => {
  const { db, route, login, info, cancellations } = await accounts(t, () => Response.json({ cancelled: false }));
  const alice = await login("alice");
  const other = await login("alice");
  db.exec("CREATE TRIGGER refuse BEFORE DELETE ON session BEGIN SELECT RAISE(ABORT, 'private details'); END");
  const response = await route(alice, "/account/unlink-google", { id: "alice-google" });
  assert.equal(response.status, 409);
  const result = await response.json();
  assert.equal(result.committed, true);
  assert.equal(result.error, "sessions_not_revoked");
  assert.match(result.message, /Sign out of all sessions/);
  assert.match(result.message, /Pending device codes/);
  assert.deepEqual(cancellations, [aliceCodes]);
  assert.doesNotMatch(result.message, /private details/);
  assert.deepEqual((await info(other)).googleAccounts, []);
});

test("Better Auth revokes other sessions only after successful backup changes", async t => {
  const { db, route, login, info, cancellations } = await accounts(t);
  const alice = await login("alice");
  const second = await login("alice");
  const bob = await login("bob");
  assert.equal((await info(alice)).fresh, true);
  for (const id of ["alice-discord", "alice-credential", "bob-google", "alice"]) {
    assert.equal((await route(alice, "/account/unlink-google", { id })).status, 404);
  }
  assert.ok((await info(second)).user);
  assert.deepEqual(cancellations, []);
  const unlink = await route(alice, "/account/unlink-google", { id: "alice-google" });
  assert.deepEqual(await unlink.json(), { status: true });
  assert.deepEqual(cancellations, [aliceCodes]);
  assert.equal((await info(second)).user, undefined);
  const third = await login("alice");
  const remove = id => route(alice, "/api/auth/passkey/delete-passkey", { id });
  assert.equal((await remove("bob-key")).ok, false);
  assert.ok((await info(third)).user);
  assert.deepEqual(cancellations, [aliceCodes]);
  assert.equal((await remove("alice-key")).status, 200);
  assert.deepEqual(cancellations, [aliceCodes, aliceCodes]);
  assert.equal((await info(third)).user, undefined);
  const updated = await info(alice);
  assert.deepEqual(updated.providers.sort(), ["credential", "discord"]);
  assert.deepEqual(updated.passkeys, []);
  const fourth = await login("alice");
  db.exec("DELETE FROM account WHERE id = 'alice-credential'; UPDATE user SET username = NULL WHERE id = 'alice'");
  const enroll = username => route(alice, "/account/password", { username, newPassword: "local test password" });
  assert.equal((await enroll("bob")).status, 400);
  assert.ok((await info(fourth)).user);
  assert.equal((await enroll("alice")).status, 200);
  assert.deepEqual(cancellations, [aliceCodes, aliceCodes, aliceCodes]);
  assert.equal((await info(fourth)).user, undefined);
  const fifth = await login("alice");
  const revoked = await route(alice, "/api/auth/revoke-sessions", {});
  assert.equal(revoked.status, 200);
  assert.deepEqual(cancellations, [aliceCodes, aliceCodes, aliceCodes, aliceCodes]);
  assert.match(revoked.headers.get("Set-Cookie"), /Max-Age=0/);
  for (const cookie of [alice, fifth]) assert.equal((await info(cookie)).user, undefined);
  const other = await info(bob);
  assert.equal(other.googleAccounts[0].id, "bob-google");
  assert.equal(other.passkeys[0].name, "Phone");
});

test("account routes admit only the intended sign-in and backup actions", async () => {
  for (const [path, body] of [
    ["sign-up/email", {}], ["sign-in/email", {}], ["update-user", { discordId: "9" }],
    ["link-social", { provider: "discord" }], ["link-social", { provider: "google" }],
    ["sign-in/social", { provider: "other" }], ["passkey/verify-registration", {}],
  ]) {
    const request = new Request(`${origin}/api/auth/${path}`, {
      method: "POST", headers: { Origin: origin, "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    const result = await routeAccount(request, env, {}, { api: { getSession: async () => null } });
    assert.ok([401, 404].includes(result.status), path);
  }
});
