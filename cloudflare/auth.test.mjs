import assert from "node:assert/strict";
import { migrations } from "./tests/migrations.mjs";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";
import fc from "fast-check";
import { createAuth } from "./auth.mjs";
import { passwordProblem } from "./password.mjs";
import { routeAccount } from "./account.mjs";

const origin = "https://auth.example.org";
const discordId = "123456789012345678";
const guild = "234567890123456789";
const role = "345678901234567890";
const email = "member@example.org";
const scope = "identify email guilds.members.read";
const migration = migrations.join("\n");

function cookies(response) {
  return response.headers.getSetCookie().map(value => value.split(";")[0]).join("; ");
}

function fixture(t, ctx) {
  const db = new DatabaseSync(":memory:");
  t.after(() => db.close());
  db.exec(migration);
  const sent = [];
  const env = {
    RESET_FROM: "account@example.org", EMAIL: { send: mail => sent.push(mail) },
    PUBLIC_ORIGIN: origin, BETTER_AUTH_SECRET: crypto.randomUUID(),
    DISCORD_CLIENT_ID: "discord", DISCORD_CLIENT_SECRET: "secret",
    DISCORD_GUILD_ID: guild, DISCORD_ROLE_ID: role,
    GOOGLE_CLIENT_ID: "google", GOOGLE_CLIENT_SECRET: "secret",
  };
  const f = {
    db, env, sent, scope, profile: { id: discordId, username: "member", email, verified: true },
    member: { user: { id: discordId }, roles: [role], pending: false },
    google: { sub: "google-id", name: "Member", email: "other@example.org", email_verified: true },
    checks: 0, cancellations: [], cancel: () => Response.json({ cancelled: true }),
  };
  // Better Auth performs its own code exchange. Mock only the provider
  // network, including Google's token-endpoint ID token.
  t.mock.method(globalThis, "fetch", async url => {
    const token = { token_type: "Bearer", access_token: "access", refresh_token: "refresh" };
    if (String(url) === "https://discord.com/api/oauth2/token") {
      return Response.json({ ...token, scope: f.scope });
    }
    if (String(url) === "https://oauth2.googleapis.com/token") {
      const payload = Buffer.from(JSON.stringify(f.google)).toString("base64url");
      return Response.json({ ...token, id_token: `e30.${payload}.mock` });
    }
    throw new Error(`Unexpected fetch: ${url}`);
  });
  const registry = { getByName: () => ({ fetch: async request => {
    if (request === `${origin}/internal/limit`) return new Response(null, { status: 204 });
    f.cancellations.push([request.url, await request.json()]);
    return f.cancel();
  } }) };
  const context = { ...ctx, exports: { Registration: registry } };
  f.auth = createAuth(env, db, async (url, init) => {
    assert.equal(init.headers.Authorization, "Bearer access");
    const me = "https://discord.com/api/v10/users/@me";
    if (url === me) return Response.json(f.profile);
    assert.equal(url, `${me}/guilds/${guild}/member`);
    f.checks++;
    return f.member instanceof Response ? f.member : Response.json(f.member);
  }, context);
  f.request = (path, body, cookie = "") => f.auth.handler(new Request(`${origin}/api/auth/${path}`, {
    method: body ? "POST" : "GET",
    headers: { Origin: origin, Cookie: cookie, "Content-Type": "application/json" },
    body: JSON.stringify(body),
  }));
  f.route = (path, cookie, body) => routeAccount(new Request(origin + path, {
    method: body ? "POST" : "GET",
    headers: { Origin: origin, Cookie: cookie, "Content-Type": "application/json" },
    body: JSON.stringify(body),
  }), env, context, f.auth);
  f.oauth = async (provider, session = "", error = null, beforeCallback) => {
    const callbackURL = `${origin}/done`;
    const start = await f.request(session ? "link-social" : "sign-in/social", {
      provider, callbackURL, disableRedirect: true, requestSignUp: true,
    }, session);
    assert.equal(start.status, 200);
    const params = new URL((await start.json()).url).searchParams;
    assert.equal(params.get("redirect_uri"), `${origin}/api/auth/callback/${provider}`);
    if (provider === "discord") assert.equal(params.get("scope"), scope);
    const query = new URLSearchParams({ code: "mock-code", state: params.get("state") });
    beforeCallback?.();
    const result = await f.request(`callback/${provider}?${query}`, undefined, [cookies(start), session].filter(Boolean).join("; "));
    assert.equal(result.status, 302);
    const location = new URL(result.headers.get("Location"));
    assert.equal(location.searchParams.get("error"), error);
    if (!error) assert.equal(location.href, callbackURL);
    return cookies(result);
  };
  return f;
}

test("authentication requires a secret of at least 32 characters", t => {
  const { env, db } = fixture(t);
  const secret = crypto.randomUUID().replaceAll("-", "");
  for (const value of [undefined, { length: 32 }, secret.slice(1)]) {
    assert.throws(() => createAuth({ ...env, BETTER_AUTH_SECRET: value }, db), /invalid authentication/);
  }
  assert.doesNotThrow(() => createAuth({ ...env, BETTER_AUTH_SECRET: secret }, db));
});

test("Discord admission requires a verified email and the exact granted membership scope", async t => {
  const f = fixture(t);
  for (const verified of [false, undefined, "true"]) {
    f.profile.verified = verified;
    await f.oauth("discord", "", "discord_membership_required");
  }
  f.profile.verified = true;
  f.profile.email = null;
  await f.oauth("discord", "", "unable_to_get_user_info");
  f.profile.email = email;
  for (const granted of [undefined, "identify email", "identify email guilds.members.read.other"]) {
    f.scope = granted;
    await f.oauth("discord", "", "discord_membership_required");
  }
  assert.equal(f.checks, 0);
  assert.equal(f.db.prepare("SELECT * FROM user").get(), undefined);
});

test("only new Discord users need the configured guild role to sign in", async t => {
  const f = fixture(t);
  for (const member of [
    { ...f.member, roles: [guild] },
    { ...f.member, pending: true },
    { ...f.member, user: { id: "999" } },
    { ...f.member, guild_id: "999" },
    { ...f.member, roles: role },
    new Response(null, { status: 503 }),
  ]) {
    f.member = member;
    await f.oauth("discord", "", "discord_membership_required");
    for (const table of ["user", "account", "session"]) {
      assert.equal(f.db.prepare(`SELECT * FROM ${table}`).get(), undefined);
    }
  }
});

test("the exact role belongs to one Discord callback, not the account or browser", async t => {
  const f = fixture(t);
  const check = async expected => {
    const cookie = await f.oauth("discord");
    const { session } = await (await f.request("get-session", undefined, cookie)).json();
    assert.equal(Object.hasOwn(session, "discordRole"), false);
    const saved = f.db.prepare("SELECT discordSignIn, discordRole FROM session WHERE id = ?").get(session.id);
    assert.equal(saved.discordSignIn, 1);
    assert.equal(saved.discordRole, expected);
  };
  const exact = `${discordId}:${guild}:${role}`;
  const good = f.member;
  await check(exact);
  for (const member of [
    { ...good, roles: [] }, { ...good, pending: true }, { ...good, user: { id: "999" } },
    { ...good, guild_id: "999" }, { ...good, roles: role }, new Response(null, { status: 503 }),
  ]) {
    f.member = member;
    await check(null);
  }
  f.member = good;
  f.scope = "identify email guilds.members.read.other";
  await check(null);
  f.scope = scope;
  await check(exact);
  assert.equal(f.checks, 8);
});

test("Discord login follows the provider ID, never a matching email", async t => {
  const f = fixture(t);
  const session = await f.oauth("discord");
  assert.equal(f.checks, 1);
  const update = await f.request("update-user", { discordId: "999" }, session);
  assert.equal(update.status, 400);
  f.profile.id = "999";
  await f.oauth("discord", "", "account_not_linked");
  await f.oauth("discord", session, "discord_already_bound");
  f.profile.id = discordId;
  f.profile.verified = false;
  f.scope = "identify";
  f.member = null;
  for (const changed of ["changed@example.org", null]) {
    f.profile.email = changed;
    const again = await f.oauth("discord");
    const { user } = await (await f.request("get-session", undefined, again)).json();
    assert.equal(user.discordId, discordId);
    assert.equal(user.email, email);
    assert.equal(user.emailVerified, true);
  }
  assert.equal(f.checks, 1);
});

test("a later verified Discord address replaces recovery and invalidates old links", async t => {
  const f = fixture(t);
  const session = await f.oauth("discord");
  const enroll = await f.route("/account/password", session, { username: "River", newPassword: "first local password" });
  assert.equal(enroll.status, 200);
  const reset = async email => {
    const reply = await f.route("/api/auth/request-password-reset", "", { email });
    assert.equal(reply.status, 200);
  };
  await reset(email);
  const token = decodeURIComponent(f.sent.pop().text.match(/\/account\/reset#(\S+)/)[1]);
  f.profile.email = "new@example.org";
  f.profile.verified = false;
  const paused = await f.oauth("discord");
  const info = async cookie => (await (await f.route("/account/info", cookie)).json()).user;
  assert.equal((await info(paused)).recoveryBlocked, true);
  await reset(email);
  assert.equal(f.sent.length, 0);
  f.profile.verified = true;
  const updated = await f.oauth("discord");
  assert.equal((await info(updated)).email, f.profile.email);
  assert.equal((await f.route("/api/auth/reset-password", "", { token, newPassword: "second password" })).ok, false);
  await reset(email);
  await reset(f.profile.email);
  assert.deepEqual(f.sent.map(m => m.to), [f.profile.email]);
});

test("a reassigned verified mailbox cannot recover either member until resolved", async t => {
  const f = fixture(t);
  await f.oauth("discord");
  f.profile.id = f.member.user.id = "999";
  f.profile.email = "another@example.org";
  await f.oauth("discord");
  f.profile.email = email;
  await f.oauth("discord");
  const blocked = () => f.db.prepare("SELECT discordId FROM user WHERE recoveryBlocked = 1")
    .all().map(row => row.discordId).sort();
  assert.deepEqual(blocked(), [discordId, "999"]);
  f.profile.id = discordId;
  f.profile.email = "moved@example.org";
  await f.oauth("discord");
  assert.deepEqual(blocked(), ["999"]);
  f.profile.id = "999";
  f.profile.email = email;
  await f.oauth("discord");
  assert.deepEqual(blocked(), []);
});

test("a stranded admission cannot be inherited or bypass the membership check", async t => {
  const f = fixture(t);
  f.db.prepare(`INSERT INTO user (id,name,email,emailVerified,createdAt,updatedAt,discordId)
    VALUES ('unused','river',?,1,'2000-01-01','2000-01-01',?)`).run(email, discordId);
  f.profile.id = "999";
  await f.oauth("discord", "", "discord_membership_required");
  assert.equal(f.db.prepare("SELECT * FROM user").get(), undefined);
  f.profile.id = discordId;
  const cookie = await f.oauth("discord");
  const { user } = await (await f.request("get-session", undefined, cookie)).json();
  assert.equal(user.discordId, discordId);
  assert.notEqual(user.id, "unused");
  assert.equal(f.checks, 2);
});

test("generated provider logins admit only eligible Discord IDs and explicitly linked Google IDs", async t => {
  const f = fixture(t);
  const session = await f.oauth("discord");
  f.google.sub = discordId;
  await f.oauth("google", session);
  const attempt = fc.record({
    provider: fc.constantFrom("discord", "google"), id: fc.constantFrom(discordId, "1", "2"),
    verified: fc.boolean(), granted: fc.boolean(), member: fc.boolean(),
  });
  await fc.assert(fc.asyncProperty(fc.array(attempt, { minLength: 2, maxLength: 8 }), async attempts => {
    f.db.prepare("DELETE FROM user WHERE discordId != ?").run(discordId);
    f.db.prepare("UPDATE user SET email = ?, recoveryBlocked = 0 WHERE discordId = ?").run(email, discordId);
    const admitted = new Set([discordId]);
    for (const [i, { provider, id, verified, granted, member }] of attempts.entries()) {
      // Both providers can report the same ID, and emails change on every login.
      f.profile.id = f.member.user.id = f.google.sub = id;
      f.profile.email = f.google.email = `${i}@example.org`;
      f.profile.verified = verified;
      f.scope = granted ? scope : "identify email";
      f.member.roles = member ? [role] : [];
      if (provider === "discord" && verified && granted && member) admitted.add(id);
      const allowed = provider === "google" ? id === discordId : admitted.has(id);
      const error = provider === "google" ? "signup_disabled" : "discord_membership_required";
      const cookie = await f.oauth(provider, "", allowed ? null : error);
      const current = await (await f.request("get-session", undefined, cookie)).json();
      assert.equal(current?.user.discordId, allowed ? id : undefined);
      if (allowed) {
        const login = f.db.prepare("SELECT discordRole FROM session WHERE id = ?").get(current.session.id);
        assert.equal(login.discordRole, provider === "discord" && granted && member ? `${id}:${guild}:${role}` : null);
      }
      assert.deepEqual(new Set(f.db.prepare("SELECT discordId FROM user").all().map(u => u.discordId)), admitted);
    }
  }), { numRuns: 20 });
});

test("a Google link needs a recent sign-in when the provider returns", async t => {
  const f = fixture(t);
  const session = await f.oauth("discord");
  await f.oauth("google", session, "sign_in_again", () => {
    f.db.prepare("UPDATE session SET createdAt = ?").run(new Date(Date.now() - 600_000).toISOString());
  });
  assert.equal(f.db.prepare("SELECT id FROM account WHERE providerId = 'google'").get(), undefined);
  await f.oauth("google", "", "signup_disabled");
});

test("Google needs an explicit link, which may use another email", async t => {
  const f = fixture(t);
  await f.oauth("google", "", "signup_disabled");
  assert.equal(f.db.prepare("SELECT * FROM user").get(), undefined);
  const session = await f.oauth("discord");
  f.google.email = email;
  await f.oauth("google", "", "account_not_linked");
  f.google.email = "other@example.org";
  await f.oauth("google", session);
  await f.oauth("google", session);
  const google = await f.oauth("google");
  const { user } = await (await f.request("get-session", undefined, google)).json();
  assert.equal(user.discordId, discordId);
  assert.equal(user.email, email);
  const accounts = f.db.prepare("SELECT * FROM account ORDER BY providerId").all();
  assert.deepEqual(accounts.map(row => row.accountId), [discordId, f.google.sub]);
  for (const row of accounts) {
    assert.equal(row.accessToken, null);
    assert.equal(row.refreshToken, null);
    assert.equal(row.idToken, null);
  }
  const unlink = await f.request("unlink-account", { accountId: accounts[0].id }, session);
  assert.equal(unlink.status, 403);
});

test("password signup and email sign-in are disabled; passkey enrollment requires a session", async t => {
  const f = fixture(t);
  const password = "a test password";
  const options = "passkey/generate-register-options";
  const signup = await f.request("sign-up/email", { name: "Member", email, password, username: "member" });
  assert.equal(signup.status, 400);
  assert.equal((await f.request("sign-in/email", { email, password })).status, 404);
  assert.equal((await f.request(options)).status, 401);
  const session = await f.oauth("discord");
  const registration = await f.request(options, undefined, session);
  const creation = await registration.json();
  assert.equal(creation.rp.id, "auth.example.org");
  assert.equal(creation.authenticatorSelection.residentKey, "required");
  assert.equal(creation.authenticatorSelection.requireResidentKey, true);
  assert.equal(creation.authenticatorSelection.userVerification, "required");
  assert.equal(creation.extensions.credProps, true);
  const login = await (await f.request("passkey/generate-authenticate-options")).json();
  assert.equal(login.userVerification, "required");
  assert.equal(login.allowCredentials?.length ?? 0, 0);
});

test("reset cannot enroll a social-only user, even with a username and verified email", async t => {
  const f = fixture(t);
  const session = await f.oauth("discord");
  const update = await f.request("update-user", { username: "member" }, session);
  assert.equal(update.status, 200);
  const unknown = await f.request("request-password-reset", { email: "unknown@example.org" });
  const reset = await f.request("request-password-reset", { email });
  assert.equal(reset.status, 200);
  assert.deepEqual(await reset.json(), await unknown.json());
  assert.equal(f.db.prepare("SELECT * FROM verification").get(), undefined);
  assert.equal(f.db.prepare("SELECT * FROM account WHERE providerId = 'credential'").get(), undefined);
  assert.deepEqual(f.sent, []);
});

test("failed delivery allows a retry without refunding the daily reset budget", async t => {
  const f = fixture(t);
  const session = await f.oauth("discord");
  const enroll = await f.route("/account/password", session, { username: "River", newPassword: "first local password" });
  assert.equal(enroll.status, 200);
  const request = () => f.request("request-password-reset", { email });
  const deliver = f.env.EMAIL.send;
  const log = t.mock.method(console, "error", () => {});
  f.env.EMAIL.send = mail => { throw new Error(JSON.stringify(mail)); };
  const failed = await request();
  assert.equal(failed.status, 200);
  assert.deepEqual(log.mock.calls.map(call => call.arguments), [["Lalia password reset email delivery failed"]]);
  assert.equal(f.db.prepare("SELECT * FROM verification").get(), undefined);
  f.env.EMAIL.send = deliver;
  const retry = await request();
  assert.deepEqual(await retry.json(), await failed.json());
  assert.equal(f.sent.length, 1);
  f.db.exec("UPDATE user SET emailVerified = 0; UPDATE user SET emailVerified = 1");
  await request();
  assert.equal(f.sent.length, 2);
  const token = decodeURIComponent(f.sent.at(-1).text.match(/\/account\/reset#(\S+)/)[1]);
  assert.equal((await f.request("reset-password", { token, newPassword: "second password" })).status, 200);
  assert.equal((await request()).status, 200);
  assert.equal(f.sent.length, 2);
  assert.equal(f.db.prepare("SELECT * FROM verification").get(), undefined);
});

test("three reset mails per rolling day follow the mailbox across recovery changes", async t => {
  const f = fixture(t);
  // Freeze the reset trigger's clock in this private SQLite fixture.
  // Otherwise the request could cross a second boundary after the UPDATE.
  const now = Math.floor(Date.now() / 1000);
  f.db.function("unixepoch", () => now);
  const enroll = async username => {
    const session = await f.oauth("discord");
    const result = await f.route("/account/password", session, { username, newPassword: "first local password" });
    assert.equal(result.status, 200);
  };
  await enroll("River");
  const request = email => f.request("request-password-reset", { email });
  const opaque = await (await request("unknown@example.org")).json();
  async function reset(address, expected) {
    const response = await request(address);
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), opaque);
    assert.equal(f.sent.length, expected);
  }
  const links = () => f.db.prepare("SELECT count(*) AS n FROM verification").get().n;
  await reset(email, 1);
  await reset(email.toUpperCase(), 1);
  f.db.exec("UPDATE verification SET expiresAt = '2000-01-01'");
  await reset(email, 2);
  assert.equal(links(), 1);
  const token = decodeURIComponent(f.sent.at(-1).text.match(/\/account\/reset#(\S+)/)[1]);
  f.db.exec("UPDATE user SET suspended = 1");
  await reset(email, 2);
  assert.equal(links(), 0);
  f.db.exec("UPDATE user SET suspended = 0");
  assert.equal((await f.request("reset-password", { token, newPassword: "second password" })).ok, false);
  await reset(email.toUpperCase(), 3);
  f.profile.email = "changed@example.org";
  await f.oauth("discord");
  await reset(f.profile.email, 4);
  assert.equal(links(), 1);

  f.profile.email = email;
  f.profile.id = f.member.user.id = "987654321";
  await enroll("Brook");
  await reset(email, 4);
  assert.equal(links(), 1);
  const ageFirst = f.db.prepare("UPDATE resetMail SET issuedAt = ? WHERE rowid = 1");
  ageFirst.run(now - 86399);
  await reset(email, 4);
  assert.equal(links(), 1);
  ageFirst.run(now - 86400);
  await reset(email, 5);
  assert.equal(links(), 2);
  assert.deepEqual(f.sent.map(m => m.to), [email, email, email, "changed@example.org", email]);
});

test("new passwords reject repeated blocks and common phrases, not arbitrary passphrases", () => {
  fc.assert(fc.property(fc.string({ minLength: 1, maxLength: 16 }), block => {
    assert.ok(passwordProblem(block.repeat(Math.max(2, Math.ceil(15 / block.length)))));
  }));
  fc.assert(fc.property(fc.uuid(), suffix => {
    assert.equal(passwordProblem(`雪 and river ${suffix}`), undefined);
  }));
  for (const weak of ["PASSWORD123456!", "P@ssw0rd123456!", "correct horse battery staple",
    "qwertyuiopasdfgh", "123456789012345!", "abcdefghijklmno", "🪴".repeat(10), "           1234",
    "abc123abc123abc123!", "password1password2", "passwordpassword1", "9876543210987654"]) {
    assert.ok(passwordProblem(weak));
  }
});

test("only a fresh Discord session can replace a credential with the mail budget exhausted", async t => {
  const f = fixture(t);
  const discord = await f.oauth("discord");
  const username = "River";
  const password = "frost lantern cherry meadow";
  const next = "silver cottage green doorway";
  const weak = "Password123456!";
  const save = (session, body) => f.route("/account/password", session, body);
  const change = (session, newPassword = next) => save(session, { replace: true, newPassword });
  const login = password => f.route("/api/auth/sign-in/username", "", { username, password, discordSignIn: true });
  const info = async cookie => (await f.route("/account/info", cookie)).json();
  assert.equal((await change(discord)).status, 409);
  assert.equal((await save(discord, { username, newPassword: weak })).status, 400);
  assert.equal((await save(discord, { username, newPassword: password })).status, 200);
  assert.equal((await info(discord)).canReplacePassword, true);
  await f.oauth("google", discord);
  const google = await f.oauth("google");
  const local = cookies(await login(password));
  for (const session of [google, local]) {
    assert.equal((await info(session)).canReplacePassword, false);
    assert.equal((await save(session, { newPassword: next, replace: true, discordSignIn: true })).status, 403);
  }
  assert.equal((await change(discord, weak)).status, 400);
  assert.equal((await save(discord, { replace: true, username: "Other", newPassword: next })).status, 400);
  for (let i = 0; i < 3; i++) {
    f.db.exec("UPDATE verification SET expiresAt = '2000-01-01'");
    assert.equal((await f.request("request-password-reset", { email })).status, 200);
  }
  assert.equal(f.sent.length, 3);
  const token = decodeURIComponent(f.sent.at(-1).text.match(/\/account\/reset#(\S+)/)[1]);
  const reset = newPassword => f.request("reset-password", { token, newPassword });
  const refused = await reset(weak);
  assert.equal(refused.status, 400);
  assert.equal((await refused.json()).code, "WEAK_PASSWORD");
  const current = await f.oauth("discord");
  f.db.exec(`CREATE TRIGGER fail_revoke BEFORE DELETE ON verification
    BEGIN SELECT RAISE(ABORT, 'failed'); END`);
  assert.equal((await change(current)).ok, false);
  assert.ok((await info(local)).user);
  assert.equal((await login(password)).status, 200);
  assert.equal(f.db.prepare("SELECT count(*) AS n FROM verification").get().n, 1);
  f.db.exec("DROP TRIGGER fail_revoke");
  f.profile.id = f.member.user.id = "987654321";
  f.profile.email = "another@example.org";
  const other = await f.oauth("discord");
  assert.equal((await save(other, { username: "Brook", newPassword: password })).status, 200);
  await f.request("request-password-reset", { email: f.profile.email });
  const otherToken = decodeURIComponent(f.sent.pop().text.match(/\/account\/reset#(\S+)/)[1]);
  const owner = username => f.db.prepare("SELECT id FROM user WHERE username = ?").get(username).id;
  const retired = username => [`${origin}/internal/cancel-account`, { account_id: owner(username) }];
  assert.deepEqual(f.cancellations.splice(0), [retired("river"), retired("brook")]);
  const results = await Promise.all([change(current), change(discord)]);
  assert.equal(results.filter(r => r.ok).length, 1);
  assert.deepEqual(f.cancellations, [retired("river")]);
  const [winner, loser] = results[0].ok ? [current, discord] : [discord, current];
  assert.equal((await info(winner)).user.username, "river");
  for (const cookie of [loser, local, google]) assert.equal((await info(cookie)).user, undefined);
  assert.equal((await reset(password)).ok, false);
  assert.equal((await login(password)).status, 401);
  assert.equal((await login(next)).status, 200);
  assert.equal((await info(other)).user.username, "brook");
  assert.equal((await f.request("reset-password", { token: otherToken, newPassword: next }, winner)).status, 200);
  assert.deepEqual(f.cancellations, [retired("river"), retired("brook")]);
  await f.request("request-password-reset", { email });
  assert.equal(f.sent.length, 3);
  assert.equal(f.db.prepare("SELECT * FROM verification").get(), undefined);
  f.db.exec("UPDATE session SET createdAt = '2000-01-01'");
  assert.equal((await change(winner)).status, 401);
});

test("password changes survive an unavailable registry and report outstanding codes", async t => {
  const f = fixture(t);
  const session = await f.oauth("discord");
  const save = body => f.route("/account/password", session, body);
  const username = "River";
  assert.equal((await save({ username, newPassword: "first local password" })).status, 200);
  f.cancel = () => new Response("private details", { status: 503 });
  const check = async response => {
    assert.equal(response.status, 409);
    const result = await response.json();
    assert.equal(result.committed, true);
    assert.match(result.message, /Password changed.*Pending device codes/);
    assert.doesNotMatch(result.message, /private details/);
  };
  const login = password => f.request("sign-in/username", { username, password });
  await check(await save({ replace: true, newPassword: "second local password" }));
  assert.equal((await login("second local password")).status, 200);
  await f.request("request-password-reset", { email });
  const token = decodeURIComponent(f.sent.pop().text.match(/\/account\/reset#(\S+)/)[1]);
  f.cancel = () => new Response("private details");
  const reset = () => f.request("reset-password", { token, newPassword: "third local password" });
  assert.ok(f.db.prepare("SELECT 1 FROM session").get());
  await check(await reset());
  assert.equal(f.db.prepare("SELECT 1 FROM session").get(), undefined);
  assert.equal((await reset()).status, 400);
  assert.equal((await login("third local password")).status, 200);
  assert.equal(f.cancellations.length, 3);
});

test("restoring recovery cannot upgrade an older session; password refusals stay opaque", async t => {
  const f = fixture(t);
  const session = await f.oauth("discord");
  const username = "River";
  const password = "brass notebook twilit oak";
  const save = (cookie, body) => f.route("/account/password", cookie, { newPassword: password, ...body });
  assert.equal((await save(session, { username })).status, 200);
  f.profile.verified = false;
  const blocked = await f.oauth("discord");
  assert.equal((await save(blocked, { replace: true })).status, 403);
  f.profile.verified = true;
  const restored = await f.oauth("discord");
  for (const cookie of [session, blocked]) assert.equal((await save(cookie, { replace: true })).status, 403);
  assert.equal((await save(restored, { replace: true })).status, 200);
  const login = password => f.request("sign-in/username", { username, password });
  const wrong = await (await login("wrong password")).json();
  for (const update of ["emailVerified = 0", "emailVerified = 1, suspended = 1"]) {
    f.db.exec(`UPDATE user SET ${update}`);
    const refused = await login(password);
    assert.equal(refused.status, 401);
    assert.deepEqual(await refused.json(), wrong);
    assert.equal(cookies(refused), "");
  }
});

test("failed password enrollment leaves neither a username nor a credential", async t => {
  const f = fixture(t);
  const session = await f.oauth("discord");
  const before = f.db.prepare("SELECT * FROM user").get();
  const enroll = (username, newPassword = "a test password") =>
    f.route("/account/password", session, { username, newPassword });
  for (const invalid of ["", "ab", "a".repeat(31), "bad name", "Kelvin"]) {
    assert.equal((await enroll(invalid)).status, 400);
  }
  for (const length of [14, 129]) {
    assert.equal((await enroll("River", "cherry pane wind ".repeat(8).slice(0, length))).status, 400);
  }
  f.db.exec(`CREATE TRIGGER fail_insert BEFORE INSERT ON account
    WHEN NEW.providerId = 'credential' BEGIN SELECT RAISE(ABORT, 'insert failed'); END`);
  assert.equal((await enroll("River")).status, 400);
  assert.deepEqual(f.db.prepare("SELECT * FROM user").get(), before);
  assert.equal(f.db.prepare("SELECT * FROM account WHERE providerId = 'credential'").get(), undefined);
  f.db.exec("DROP TRIGGER fail_insert");
  assert.equal((await enroll("River")).status, 200);
});

test("racing enrollments keep the winning username and password together", async t => {
  const f = fixture(t);
  const session = await f.oauth("discord");
  const choices = ["Summer", "Winter"];
  const results = await Promise.all(choices.map(username =>
    f.route("/account/password", session, { username, newPassword: `password for ${username}` })));
  assert.equal(results.filter(r => r.ok).length, 1);
  const winner = choices[results.findIndex(r => r.ok)];
  const user = f.db.prepare("SELECT * FROM user").get();
  assert.equal(user.username, winner.toLowerCase());
  assert.equal(user.displayUsername, winner);
  const login = await f.route("/api/auth/sign-in/username", "", {
    username: winner, password: `password for ${winner}`,
  });
  assert.equal(login.status, 200);
});

test("enrolled usernames are unique and password recovery revokes existing sign-ins", async t => {
  const tasks = [];
  const f = fixture(t, { waitUntil: task => tasks.push(task) });
  const session = await f.oauth("discord");
  const username = "River";
  const password = "first local password";
  const enroll = (cookie, username) => f.route("/account/password", cookie, { username, newPassword: password });
  assert.equal((await enroll(session, username)).status, 200);
  assert.equal(f.cancellations.length, 1);
  const info = await (await f.route("/account/info", session)).json();
  assert.equal(info.user.username, "river");
  assert.ok(info.providers.includes("credential"));
  assert.equal((await enroll(session, "changed")).status, 409);
  f.profile.id = f.member.user.id = "987654321";
  f.profile.email = "another@example.org";
  const another = await f.oauth("discord");
  assert.equal((await enroll(another, "RIVER")).status, 400);
  const login = password => f.route("/api/auth/sign-in/username", "", { username, password });
  const original = await login(password);
  assert.equal(original.status, 200);
  const delivery = Promise.withResolvers();
  f.env.EMAIL.send = async mail => {
    await delivery.promise;
    f.sent.push(mail);
  };
  const request = email => f.route("/api/auth/request-password-reset", "", { email });
  const opaque = await (await request("unknown@example.org")).json();
  for (const response of await Promise.all([request(email), request(email.toUpperCase()), request(email)])) {
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), opaque);
  }
  assert.equal(f.db.prepare("SELECT count(*) AS n FROM verification").get().n, 1);
  assert.equal(tasks.length, 1);
  assert.equal(f.sent.length, 0);
  delivery.resolve();
  await tasks[0];
  assert.equal(f.sent.length, 1);
  assert.equal(f.sent[0].to, email);
  const token = decodeURIComponent(f.sent[0].text.match(/\/account\/reset#(\S+)/)[1]);
  const newPassword = "second local password";
  const reset = () => f.route("/api/auth/reset-password", "", { token, newPassword });
  assert.deepEqual((await Promise.all([reset(), reset()])).map(r => r.status).sort(), [200, 400]);
  assert.equal((await reset()).ok, false);
  assert.equal(f.cancellations.length, 2);
  assert.deepEqual(f.cancellations[1], f.cancellations[0]);
  assert.equal(f.db.prepare("SELECT * FROM verification").get(), undefined);
  for (const cookie of [session, cookies(original)]) {
    assert.equal((await (await f.route("/account/info", cookie)).json()).user, undefined);
  }
  assert.equal((await login(password)).ok, false);
  assert.equal((await login(newPassword)).status, 200);
  assert.equal((await (await f.route("/account/info", another)).json()).user.discordId, f.profile.id);
});
