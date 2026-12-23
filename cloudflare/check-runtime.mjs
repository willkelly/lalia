// Exercise the actual multi-module build, WebCrypto, D1 and Durable Object
// storage on workerd. Discord and email delivery are simulated.
import assert from "node:assert/strict";
import { generateKeyPairSync, hash, randomBytes, sign } from "node:crypto";
import { readFileSync } from "node:fs";
import { CoreHeaders } from "miniflare";
import { readBuild, sourceArchive } from "./notices.mjs";
import { discord, migrate, origin, relayToken, runtime } from "./tests/runtime.mjs";

const release = process.argv[2] === "--release";
if (process.argv.length !== (release ? 3 : 2)) throw new Error("Usage: node check-runtime.mjs [--release]");
const build = readBuild({ allowDevelopment: !release, reportSize: release });
const archive = build && sourceArchive(build.source, build.modules, build.verifier);
const archiveSHA256 = archive && hash("sha256", archive);
async function page(response) {
  assert.equal(response.headers.get("Cache-Control"), "no-store");
  const html = await response.text();
  const link = html.match(/<a href="([^"]+)" rel="noreferrer">Worker source code \(AGPL-3\.0-or-later\)<\/a>/);
  if (build?.sourceURL) {
    assert.ok(build.sourceURL.includes(build.source));
    assert.equal(link?.[1], build.sourceURL);
    assert.equal(html.match(/SHA-256: <samp>([0-9a-f]{64})<\/samp>/)?.[1], archiveSHA256);
  } else {
    assert.doesNotMatch(html, /Worker source code|SHA-256: <samp>/);
  }
  return html;
}

const { mf, secondLocation, fixedBurstWindow } = runtime();
const { publicKey, privateKey } = generateKeyPairSync("ed25519");
const endpoint = Buffer.from(publicKey.export({ format: "jwk" }).x, "base64url").toString("hex");
const attempt = randomBytes(32).toString("hex");
const cookies = response => response.headers.getSetCookie().map(c => c.split(";")[0]).join("; ");
// dispatchFetch's HTTP client overwrites Sec-Fetch-Mode with "cors".
const navigate = {
  "Sec-Fetch-Site": "cross-site", [CoreHeaders.SEC_FETCH_MODE]: "navigate", "Sec-Fetch-Dest": "document",
};
const fetch = (path, init) => mf.dispatchFetch(origin + path, { redirect: "manual", ...init });
const post = (path, data, cookie = "", ip = "192.0.2.1") => fetch(path, {
  method: "POST", headers: {
    Origin: origin, Cookie: cookie, "Content-Type": "application/json", "CF-Connecting-IP": ip,
  },
  body: JSON.stringify(data),
});
function proof(operation, code) {
  const issued_at = Math.floor(Date.now() / 1000);
  const fields = [`lalia/registration/${operation}`, origin, attempt, endpoint, issued_at];
  if (code) fields.push(code);
  const signature = sign(null, Buffer.from(fields.join("\n") + "\n"), privateKey).toString("hex");
  return { endpoint, attempt, issued_at, signature, code };
}
async function device(operation, code, expected = 200) {
  const result = await post(`/register/${operation}`, proof(operation, code));
  assert.equal(result.status, expected, operation);
  return result.json();
}

async function relay(allowed) {
  const reply = await fetch("/relay-auth", {
    method: "POST", headers: {
      Authorization: `Bearer ${relayToken}`, "X-Iroh-Endpoint-Id": endpoint, "X-Iroh-NodeId": endpoint,
    },
  });
  assert.equal(reply.status, allowed ? 200 : 403);
  assert.equal(reply.headers.get("X-Lalia-Endpoint"), endpoint);
  assert.equal(await reply.text(), String(allowed));
  assert.equal(reply.headers.get("Cache-Control"), "no-store");
}

try {
  for (const path of ["/source", "/source/", `/source/lalia-worker-${"0".repeat(40)}-src.tar.gz`]) {
    const response = await fetch(path);
    assert.equal(response.status, 404);
    assert.equal(response.headers.get("Cache-Control"), "no-store");
  }
  if (build) {
    const filename = `lalia-${build.verifier ? "recovery-" : ""}worker-${build.source}-src.tar.gz`;
    const path = `/source/${filename}`;
    assert.equal(build.sourceURL, path);
    const download = await fetch(path);
    assert.equal(download.status, 200);
    assert.equal(download.headers.get("Cache-Control"), "public, max-age=31536000, immutable");
    assert.equal(download.headers.get("Content-Type"), "application/gzip");
    assert.equal(download.headers.get("Content-Disposition"), `attachment; filename="${filename}"`);
    assert.equal(download.headers.get("X-Content-Type-Options"), "nosniff");
    const bytes = Buffer.from(await download.arrayBuffer());
    const downloadSHA256 = hash("sha256", bytes);
    assert.equal(downloadSHA256, archiveSHA256);
    if (release) {
      const manifest = JSON.parse(readFileSync(".cloudflare/notices/SOURCE.json"));
      assert.equal(manifest.source, build.source);
      assert.equal(manifest.sourceURL, path);
      assert.equal(downloadSHA256, manifest.archiveSHA256, "Anonymous download differs from SOURCE.json");
    }
    assert.deepEqual(bytes, archive);
    const head = await fetch(path, { method: "HEAD" });
    assert.equal(head.status, 200);
    assert.equal(head.headers.get("Cache-Control"), download.headers.get("Cache-Control"));
    assert.equal(await head.text(), "");
    assert.equal((await fetch(`${path}?extra`, { method: "HEAD" })).headers.get("Cache-Control"), "no-store");
    assert.equal((await fetch(`${path}/`)).status, 404);
    for (const method of ["POST", "PUT", "OPTIONS"]) {
      const response = await fetch(path, { method });
      assert.equal(response.status, 404);
      assert.equal(response.headers.get("Cache-Control"), "no-store");
    }
  }
  assert.match(await page(await fetch("/account")), /Continue with Discord/);
  const db = await migrate(mf);
  const first = await device("begin");
  assert.equal(first.status, "pending");
  assert.deepEqual(await device("begin"), first);
  const url = new URL(first.browser_url);
  assert.equal(url.search, "");
  assert.match(url.hash, /^#ticket=[0-9a-f]{64}$/);
  let ticket = url.hash.slice("#ticket=".length);
  const callbackURL = `/account?resume=${crypto.randomUUID()}`;
  const open = await fetch(url.pathname + url.search);
  assert.equal(open.status, 200);
  assert.match(await page(open), /Continue with Discord/);
  assert.match(await page(await fetch(callbackURL)), /Continue with Discord/);
  assert.match(await page(await fetch("/account/reset")), /Reset your password/);
  assert.equal((await post("/internal/confirm", { ticket, discord })).status, 404);
  const login = await post("/api/auth/sign-in/social", { provider: "discord", callbackURL, disableRedirect: true });
  assert.equal(login.status, 200);
  const verification = await db.prepare("SELECT value FROM verification").all();
  assert.ok(verification.results.length > 0);
  assert.ok(verification.results.every(row => !row.value.includes(ticket)));
  const state = new URL((await login.json()).url).searchParams.get("state");
  const callback = await fetch(`/api/auth/callback/discord?code=mock&state=${encodeURIComponent(state)}`,
    { headers: { ...navigate, Cookie: cookies(login) } });
  assert.equal(callback.status, 302);
  assert.equal(new URL(callback.headers.get("Location"), origin).href, origin + callbackURL);
  const headers = { Origin: origin, Cookie: cookies(callback) };
  const info = await (await fetch("/account/info", {
    method: "POST", headers: { ...headers, "Content-Type": "application/json" },
    body: JSON.stringify({ ticket }),
  })).json();
  assert.equal(info.user?.discordId, discord);
  const checkedRole = () => db.prepare("SELECT discordRole FROM session").first("discordRole");
  assert.equal(await checkedRole(), `${discord}:111:222`);
  assert.equal(info.endpoint, endpoint);
  assert.equal((await device("status")).status, "pending");
  const confirm = () => fetch("/register/confirm", {
    method: "POST", headers: { ...headers, "Content-Type": "application/x-www-form-urlencoded" },
    body: `ticket=${ticket}`,
  });
  const readCode = async () => (await page(await confirm())).match(/<code>([0-9]{8})<\/code>/)?.[1];
  const endpoints = async () => (await fetch("/account/endpoints", { headers })).json();
  const discarded = await readCode();
  const { pending } = await endpoints();
  assert.equal(pending.length, 1);
  const [{ confirmation, deadline }] = pending;
  assert.match(confirmation, /^[0-9a-f]{64}$/);
  assert.ok(Number.isSafeInteger(deadline));
  assert.deepEqual(pending, [{ endpoint, confirmation, deadline }]);
  const cancel = () => fetch("/account/cancel-code", {
    method: "POST", headers: { ...headers, "Content-Type": "application/json" },
    body: JSON.stringify({ endpoint, confirmation }),
  });
  assert.equal((await cancel()).status, 200);
  assert.deepEqual(await device("finish", discarded, 409), { error: "code_unavailable" });
  assert.deepEqual(await device("status"), { status: "retry" });
  const code = await readCode();
  assert.ok(code);
  assert.equal((await cancel()).status, 409);
  assert.equal((await device("status")).status, "code_required");
  const account = await db.prepare("SELECT id FROM user WHERE discordId = ?").bind(discord).first();
  assert.equal(await db.prepare("SELECT julianday(createdAt) IS NOT NULL AS parsed FROM user").first("parsed"), 1);
  assert.notEqual(account.id, discord);
  const registered = { status: "registered", account_id: account.id };
  const suspend = value => db.prepare("UPDATE user SET suspended = ? WHERE id = ?").bind(value, account.id).run();
  await suspend(1);
  assert.equal((await (await fetch("/account/info", { headers })).json()).user, undefined);
  assert.deepEqual(await device("finish", code, 403), { error: "account_disabled" });
  await suspend(0);
  assert.deepEqual(await device("status"), { status: "retry" });
  async function loginAgain() {
    const relogin = await post("/api/auth/sign-in/social", { provider: "discord", callbackURL, disableRedirect: true });
    const again = new URL((await relogin.json()).url).searchParams.get("state");
    const back = await fetch(`/api/auth/callback/discord?code=mock&state=${encodeURIComponent(again)}`,
      { headers: { ...navigate, Cookie: cookies(relogin) } });
    assert.equal(back.status, 302);
    headers.Cookie = cookies(back);
  }
  await loginAgain();
  assert.equal(await checkedRole(), `${discord}:111:222`);
  const beforeSignOut = await readCode();
  assert.ok(beforeSignOut);
  const signOut = await post("/api/auth/revoke-sessions", {}, headers.Cookie);
  assert.equal(signOut.status, 200);
  assert.match(signOut.headers.get("Set-Cookie"), /Max-Age=0/);
  assert.deepEqual(await device("finish", beforeSignOut, 409), { error: "code_unavailable" });
  await loginAgain();
  const replacement = await readCode();
  assert.ok(replacement);
  await relay(false);
  assert.deepEqual(await device("finish", replacement), registered);
  await relay(true);
  assert.deepEqual(await device("finish", replacement), registered);
  assert.deepEqual(await device("status"), registered);
  await suspend(1);
  await relay(false);
  assert.deepEqual(await device("status", undefined, 403), { error: "account_disabled" });
  await suspend(0);
  await relay(true);
  assert.deepEqual(await device("status"), registered);
  await loginAgain();
  assert.deepEqual(await endpoints(), { endpoints: [endpoint], pending: [] });
  const remove = await fetch("/account/remove-endpoint", {
    method: "POST", headers: { ...headers, "Content-Type": "application/json" },
    body: JSON.stringify({ endpoint }),
  });
  assert.equal(remove.status, 200);
  await relay(false);
  assert.deepEqual(await endpoints(), { endpoints: [], pending: [] });
  const next = await device("begin");
  assert.equal(next.status, "pending");
  ticket = new URL(next.browser_url).hash.slice("#ticket=".length);
  for (const path of ["/account", "/account/client.js", "/account/info", "/internal/limit"]) {
    const response = await fetch(path);
    assert.equal(response.headers.get("cache-control"), "no-store");
    assert.match(response.headers.get("content-security-policy"), /frame-ancestors 'none'/);
    assert.equal(response.headers.get("x-content-type-options"), "nosniff");
    assert.equal(response.headers.get("referrer-policy"), "strict-origin");
    assert.match(response.headers.get("strict-transport-security"), /max-age=31536000/);
    assert.match(response.headers.get("permissions-policy"), /camera=\(\)/);
  }
  const reset = "/api/auth/request-password-reset";
  for (let i = 0; i < 3; ++i) {
    assert.equal((await post(reset, { email: "unknown@example.org" })).status, 200);
  }
  const refused = await post(reset, { email: "UNKNOWN@example.org" });
  assert.equal(refused.status, 429);
  assert.ok(Number(refused.headers.get("Retry-After")) > 0);

  const username = "River_1";
  const password = "first local password";
  const weak = "Password123456!";
  assert.equal((await post("/account/password", { username, newPassword: weak }, headers.Cookie)).status, 400);
  const enroll = () => post("/account/password", { username, newPassword: password }, headers.Cookie);
  await db.prepare(`CREATE TRIGGER fail_insert BEFORE INSERT ON account
    WHEN NEW.providerId = 'credential' BEGIN SELECT RAISE(ABORT, 'insert failed'); END`).run();
  assert.equal((await enroll()).status, 400);
  assert.equal(await db.prepare("SELECT username FROM user").first("username"), null);
  assert.equal(await db.prepare("SELECT * FROM account WHERE providerId = 'credential'").first(), null);
  await db.prepare("DROP TRIGGER fail_insert").run();
  const beforeEnrollment = await readCode();
  assert.ok(beforeEnrollment);
  assert.equal((await enroll()).status, 200);
  assert.deepEqual(await device("finish", beforeEnrollment, 409), { error: "code_unavailable" });
  assert.equal((await enroll()).status, 409);
  // Exercise password sign-in from a second client with its own burst budget.
  const signIn = password => post("/api/auth/sign-in/username", { username: "river_1", password }, "", "192.0.2.2");
  assert.equal((await signIn(password)).status, 200);
  const email = "river@example.org";
  assert.equal((await post("/api/auth/request-password-reset", { email })).status, 200);
  const outbox = new URL("/cdn-cgi/local/explorer/api/local/email/sending", await mf.ready);
  const { result: messages } = await (await mf.dispatchFetch(outbox)).json();
  assert.equal(messages.length, 1);
  assert.deepEqual(messages[0].to, [email]);
  outbox.searchParams.set("email_id", messages[0].messageId);
  const { result: mail } = await (await mf.dispatchFetch(outbox)).json();
  const token = decodeURIComponent(mail.text.match(/\/account\/reset#(\S+)/)[1]);
  const resetPassword = newPassword => post("/api/auth/reset-password", { token, newPassword });
  const beforeReset = await readCode();
  assert.ok(beforeReset);
  assert.equal((await post("/internal/cancel-account", { account_id: account.id })).status, 404);
  assert.equal((await (await resetPassword(weak)).json()).code, "WEAK_PASSWORD");
  assert.equal((await device("status")).status, "code_required");
  const interim = "second local password";
  assert.equal((await resetPassword(interim)).status, 200);
  assert.deepEqual(await device("finish", beforeReset, 409), { error: "code_unavailable" });
  assert.equal((await (await fetch("/account/info", { headers })).json()).user, undefined);
  assert.equal((await signIn(password)).status, 401);
  const signedIn = await signIn(interim);
  assert.equal(signedIn.status, 200);
  const local = cookies(signedIn);

  const newPassword = "walnut harvest glass river";
  const change = cookie => post("/account/password", { replace: true, newPassword }, cookie);
  assert.equal((await change(local)).status, 403);
  await loginAgain();
  assert.equal((await (await fetch("/account/info", { headers })).json()).canReplacePassword, true);
  assert.equal((await post(reset, { email })).status, 200);
  const links = () => db.prepare("SELECT count(*) AS n FROM verification WHERE value = ?").bind(account.id).first("n");
  assert.equal(await links(), 1);
  const beforeChange = await readCode();
  assert.ok(beforeChange);
  await db.prepare(`CREATE TRIGGER fail_revoke BEFORE DELETE ON verification
    BEGIN SELECT RAISE(ABORT, 'failed'); END`).run();
  assert.equal((await change(headers.Cookie)).ok, false);
  await db.prepare("DROP TRIGGER fail_revoke").run();
  assert.equal(await links(), 1);
  const localUser = async () => (await (await fetch("/account/info", { headers: { ...headers, Cookie: local } })).json()).user;
  assert.ok(await localUser());
  assert.equal((await device("status")).status, "code_required");
  assert.equal((await change(headers.Cookie)).status, 200);
  assert.deepEqual(await device("finish", beforeChange, 409), { error: "code_unavailable" });
  assert.equal(await links(), 0);
  assert.equal(await localUser(), undefined);
  assert.equal((await (await fetch("/account/info", { headers })).json()).user.username, "river_1");
  assert.equal((await signIn(newPassword)).status, 200);

  // Exercise the public Worker and the real registry from a fresh /64.
  for (const [path, body, count, seconds] of [
    ["/register/begin", proof("begin"), 20, 600],
    ["/api/auth/sign-in/username", { username, password: newPassword }, 8, 300],
  ]) {
    for (let i = 0; i <= count; i++) {
      const response = await fetch(path, {
        method: "POST", body: JSON.stringify(body),
        headers: { Origin: origin, "Content-Type": "application/json", "CF-Connecting-IP": `2001:db8::${i}` },
      });
      assert.equal(response.status, i === count ? 429 : 200, `${path} request ${i + 1}`);
      if (i === count) {
        assert.equal(response.headers.get("Retry-After"), String(seconds));
        assert.equal((await response.json()).error, "rate_limited");
      }
    }
  }
  await db.prepare("UPDATE user SET emailVerified = 0 WHERE id = ?").bind(account.id).run();
  async function refusedLogin() {
    const response = await signIn(newPassword);
    assert.equal(response.status, 401);
    return response.json();
  }
  const unverified = await refusedLogin();
  await db.prepare("UPDATE user SET emailVerified = 1 WHERE id = ?").bind(account.id).run();
  await suspend(1);
  const disabled = await refusedLogin();
  const wrong = await (await signIn(password)).json();
  assert.deepEqual(disabled, wrong);
  assert.deepEqual(unverified, wrong);
  await suspend(0);
  await loginAgain();

  // One network, two locations: each stays below 80 requests, but all 30
  // authenticated requests must count toward the same registry quota.
  const list = cookie => fetch("/account/sessions", {
    headers: { "Sec-Fetch-Site": "same-origin", Cookie: cookie, "CF-Connecting-IP": "192.0.2.3" },
  });
  assert.equal((await list("")).status, 401);
  for (let i = 0; i < 30; i++) {
    if (i === 15) await secondLocation();
    assert.equal((await list(headers.Cookie)).status, 200, `Session listing ${i + 1}`);
  }
  const exhausted = await list(headers.Cookie);
  assert.equal(exhausted.status, 429);
  assert.equal(exhausted.headers.get("Retry-After"), "60");
  assert.equal((await exhausted.json()).error, "rate_limited");
  assert.equal((await list("")).status, 401);

  // Keep all three budgets in one logical window, even on slow storage.
  await fixedBurstWindow();
  const prefix = "2001:db8:1:1";
  for (let i = 0; i < 80; i++) {
    const ip = `${prefix}::${i}`;
    const options = { headers: { "CF-Connecting-IP": ip } };
    assert.equal((await fetch(`/api/auth/?n=${i}`, options)).status, 404);
    assert.equal((await fetch("/account/info", options)).status, 200);
    assert.equal((await post("/register/confirm", {}, "", ip)).status, 400);
  }
  const ip = `${prefix}::80`;
  const other = "2001:db8:1:2::80";
  // A different /64 must reach D1; request 81 from this /64 must not.
  const localDB = await mf.getD1Database("AUTH_DB");
  await localDB.prepare("ALTER TABLE session RENAME TO unavailable_session").run();
  for (const path of ["/account/info", "/register/confirm"]) {
    assert.equal((await post(path, {}, headers.Cookie, other)).status, 503);
    const result = await post(path, {}, headers.Cookie, ip);
    assert.equal(result.status, 429);
    assert.equal(result.headers.get("Retry-After"), "10");
    assert.equal((await result.json()).error, "rate_limited");
  }
  await localDB.prepare("ALTER TABLE unavailable_session RENAME TO session").run();
  const back = await fetch("/api/auth/callback/discord?code=private-code&state=private-state", {
    headers: { ...navigate, "CF-Connecting-IP": ip },
  });
  assert.equal(back.status, 429);
  assert.equal(back.headers.get("Retry-After"), "10");
  assert.match(back.headers.get("Content-Type"), /^text\/html/);
  assert.equal(back.headers.get("Referrer-Policy"), "no-referrer");
  assert.equal(back.headers.get("X-Content-Type-Options"), "nosniff");
  assert.match(back.headers.get("Content-Security-Policy"), /default-src 'none'; frame-ancestors 'none'/);
  const html = await page(back);
  assert.match(html, /Wait 10 seconds/);
  assert.match(html, /href="\/account"/);
  assert.doesNotMatch(html, /private-code|private-state/);
  const usernamePath = "/api/auth/sign-in/username";
  assert.equal((await post(usernamePath, {}, "", other)).status, 400);
  const response = await post(usernamePath, {}, "", `${prefix}::81`);
  assert.equal(response.status, 429);
  assert.equal(response.headers.get("Retry-After"), "10");
  assert.equal(response.headers.get("Cache-Control"), "no-store");
  assert.equal((await response.json()).error, "rate_limited");
} finally {
  await mf.dispose();
}
