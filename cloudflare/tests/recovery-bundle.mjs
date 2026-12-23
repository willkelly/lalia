// Run the built entry point with the same simulated Discord callback as
// check-runtime.mjs. Only this local runtime gets the ephemeral signing key.
import assert from "node:assert/strict";
import { globSync, readFileSync } from "node:fs";
import { CoreHeaders } from "miniflare";
import { discord, migrate, origin, relayToken, runtime } from "./runtime.mjs";

export async function recoveryBundle(t, wasm) {
  const modules = globSync(".cloudflare/output/v1/workers/default/bundle/assets/*.wasm");
  assert.equal(modules.length, 1, "Build with RECOVERY_SERVICE and LALIA_RECOVERY_WASM first");
  assert.ok(readFileSync(modules[0]).equals(readFileSync(wasm)));
  const { privateKey, publicKey } = await crypto.subtle.generateKey("Ed25519", true, ["sign", "verify"]);
  const service = new Uint8Array(await crypto.subtle.exportKey("raw", publicKey)).toHex();
  let identity;
  const { mf } = runtime({
    RECOVERY_SERVICE: service,
    RECOVERY_SIGNING_KEY: new Uint8Array(await crypto.subtle.exportKey("pkcs8", privateKey)).toHex(),
    DISCORD_ADMISSION: ["11".repeat(32), "22".repeat(32), "33".repeat(64)].join(":"),
  }, () => identity);
  t.after(() => mf.dispose());
  // Even without database tables, previews must work without starting a
  // sign-in, consulting the membership service or reflecting the token.
  const token = Buffer.alloc(32, 1).toString("base64url");
  const path = origin + "/invite";
  for (const method of ["GET", "HEAD"]) {
    const response = await mf.dispatchFetch(path, { method });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("Cache-Control"), "no-store");
    assert.equal(response.headers.get("Set-Cookie"), null);
    const text = await response.text();
    if (method === "HEAD") assert.equal(text, "");
    else assert.match(text, /Use invitation link/);
    assert.ok(!text.includes(token));
    assert.doesNotMatch(text, /<script|<form/i);
  }
  for (const suffix of ["?join=1", "/", "/" + token]) {
    assert.equal((await mf.dispatchFetch(path + suffix)).status, 404);
  }
  await migrate(mf, { recovery: true });
  const cookies = response => response.headers.getSetCookie().map(c => c.split(";")[0]).join("; ");
  const send = (path, body, cookie) => mf.dispatchFetch(origin + path, {
    method: "POST", redirect: "manual", headers: {
      "Content-Type": "application/json", ...cookie !== undefined && { Origin: origin, Cookie: cookie },
    }, body: JSON.stringify(body),
  });
  async function login(second) {
    identity = second ? { id: "123456789012345679", username: "brook" } : { id: discord, username: "river" };
    const start = await send("/api/auth/sign-in/social", {
      provider: "discord", callbackURL: "/account", disableRedirect: true,
    }, "");
    assert.equal(start.status, 200);
    const state = new URL((await start.json()).url).searchParams.get("state");
    const back = await mf.dispatchFetch(origin + `/api/auth/callback/discord?code=mock&state=${encodeURIComponent(state)}`, {
      redirect: "manual", headers: {
        "Sec-Fetch-Site": "cross-site", [CoreHeaders.SEC_FETCH_MODE]: "navigate",
        "Sec-Fetch-Dest": "document", Cookie: cookies(start),
      },
    });
    assert.equal(back.status, 302);
    const session = back.headers.getSetCookie().find(c => c.split("=")[0].endsWith(".session_token"));
    assert.ok(session);
    const attributes = session.split("; ").slice(1).map(v => v.toLowerCase());
    for (const attribute of ["secure", "httponly", "samesite=lax", "path=/"]) {
      assert.ok(attributes.includes(attribute), attribute);
    }
    assert.ok(!attributes.some(v => v.startsWith("domain=")));
    const cookie = cookies(back);
    const info = await (await mf.dispatchFetch(origin + "/account/info", { headers: { Cookie: cookie } })).json();
    assert.equal(info.user?.discordId, identity.id);
    assert.equal(info.recoveryFresh, true);
    assert.equal(info.recoveryService, service);
    return cookie;
  }
  const sessions = new Map([["unknown", ""]]);
  async function routed(body, session, expected = 200) {
    if (session && !sessions.has(session)) sessions.set(session, await login(session.startsWith("bob")));
    const response = await send(session ? "/account/recovery" : "/recovery/device", body, sessions.get(session));
    assert.equal(response.status, session === "unknown" ? 401 : expected, body.kind);
    assert.equal(response.headers.get("cache-control"), "no-store");
    return response.json();
  }
  // Keep the browser on loopback even for the production-shaped origin.
  // Only Discord itself is simulated; serve the built page and its API
  // responses through the same Worker, D1 and SQLite object.
  async function pageForLogin(browser) {
    const context = await browser.newContext({ serviceWorkers: "block" });
    const cookie = await login(false);
    const page = await context.newPage();
    const errors = [];
    page.on("pageerror", error => errors.push(error.message));
    t.after(() => assert.deepEqual(errors, []));
    await context.route("**/*", async route => {
      const req = route.request();
      const url = new URL(req.url());
      if (url.origin !== origin || !url.pathname.startsWith("/account")) {
        errors.push("unexpected browser request");
        return route.abort();
      }
      const headers = { Cookie: cookie };
      for (const name of ["origin", "content-type"]) {
        const value = req.headers()[name];
        if (value) headers[name] = value;
      }
      const response = await mf.dispatchFetch(url.href, {
        method: req.method(), headers, body: req.postDataBuffer() ?? undefined, redirect: "manual",
      });
      const reply = Object.fromEntries(response.headers);
      delete reply["content-length"];
      delete reply["content-encoding"];
      await route.fulfill({ status: response.status, headers: reply, body: Buffer.from(await response.arrayBuffer()) });
    });
    await page.goto(`${origin}/account#recovery`);
    return page;
  }
  async function relay(endpoint, allowed) {
    const reply = await mf.dispatchFetch(origin + "/relay-auth", {
      method: "POST", headers: { Authorization: `Bearer ${relayToken}`, "X-Iroh-Endpoint-Id": endpoint },
    });
    assert.equal(reply.status, allowed ? 200 : 403);
    assert.equal(reply.headers.get("X-Lalia-Endpoint"), endpoint);
    assert.equal(await reply.json(), allowed);
  }
  return { service, routed, pageForLogin, relay };
}
