// From cloudflare/ after building: CHROMIUM=/path/to/chromium node --test tests/passkey-runtime.mjs
import assert from "node:assert/strict";
import test from "node:test";
import { CoreHeaders } from "miniflare";
import { chromium } from "playwright-core";
import { discord, migrate, origin, runtime } from "./runtime.mjs";

// Playwright routes only the first hop of a redirect chain. Start fresh
// navigations so even the callback and its destination stay in memory.
function redirect(route, url, headers = {}) {
  return route.fulfill({ contentType: "text/html", headers: { ...headers, refresh: `0; url=${url}` } });
}

async function dispatch(mf, route, body = route.request().postDataBuffer()) {
  const request = route.request();
  const url = new URL(request.url());
  if (url.origin === "https://discord.com" && url.pathname === "/api/oauth2/authorize") {
    const callback = new URL(url.searchParams.get("redirect_uri"));
    assert.equal(callback.href, `${origin}/api/auth/callback/discord`);
    callback.searchParams.set("code", "mock");
    callback.searchParams.set("state", url.searchParams.get("state"));
    return redirect(route, callback);
  }
  assert.equal(url.origin, origin);
  const browserHeaders = await request.allHeaders();
  if (browserHeaders["sec-fetch-mode"]) browserHeaders[CoreHeaders.SEC_FETCH_MODE] = browserHeaders["sec-fetch-mode"];
  const response = await mf.dispatchFetch(url.href, {
    method: request.method(), headers: browserHeaders,
    body, redirect: "manual",
  });
  const headers = Object.fromEntries(response.headers);
  // Playwright splits newline-delimited Set-Cookie values for Chromium.
  const cookies = response.headers.getSetCookie();
  if (cookies.length) headers["set-cookie"] = cookies.join("\n");
  if (url.pathname === "/api/auth/callback/discord") {
    assert.equal(response.status, 302);
    const destination = new URL(headers.location, origin);
    assert.equal(destination.href, `${origin}/account`);
    return redirect(route, destination, headers);
  }
  return route.fulfill({ status: response.status, headers, body: Buffer.from(await response.arrayBuffer()) });
}

test("Better Auth requires a discoverable passkey and user verification at enrollment and login", async t => {
  const { mf } = runtime();
  t.after(() => mf.dispose());
  const db = await migrate(mf);
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM });
  t.after(() => browser.close());
  const context = await browser.newContext({ serviceWorkers: "block", offline: true });
  await context.route("**/*", route => dispatch(mf, route));
  const page = await context.newPage();
  const errors = [];
  page.on("requestfailed", r => errors.push([new URL(r.url()).pathname, r.failure()]));
  page.on("pageerror", error => errors.push(error.message));
  t.after(() => assert.deepEqual(errors, []));
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", {
    options: {
      protocol: "ctap2", transport: "internal", hasResidentKey: true,
      hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
    },
  });

  const click = name => page.getByRole("button", { name, exact: true }).click();
  // Simulate an authenticator that completes the ceremony without verifying
  // the user. Require the Worker itself to reject the response.
  async function rejectWithoutUV(button, ceremony) {
    await cdp.send("WebAuthn.setResponseOverrideBits", { authenticatorId, isBadUV: true });
    const verification = page.waitForResponse(`${origin}/api/auth/passkey/verify-${ceremony}`);
    await click(button);
    const response = await verification;
    const { authenticatorData } = response.request().postDataJSON().response.response;
    assert.equal(Buffer.from(authenticatorData, "base64url")[32] & 0x04, 0);
    assert.equal(response.status(), 400);
    await cdp.send("WebAuthn.setResponseOverrideBits", { authenticatorId });
  }
  const identity = page.getByText(`Discord ID: ${discord}`, { exact: true });
  await page.goto(`${origin}/account`);
  await click("Continue with Discord");
  await identity.waitFor();
  const counter = () => db.prepare(`
    SELECT counter FROM passkey JOIN user ON user.id = passkey.userId WHERE discordId = ?
  `).bind(discord).first("counter");
  await rejectWithoutUV("Add a passkey", "registration");
  assert.equal(await counter(), null);
  await cdp.send("WebAuthn.clearCredentials", { authenticatorId });
  // A browser may complete registration but report a non-discoverable key.
  const registration = `${origin}/api/auth/passkey/verify-registration`;
  await page.route(registration, route => {
    const body = route.request().postDataJSON();
    body.response.clientExtensionResults.credProps.rk = false;
    return dispatch(mf, route, JSON.stringify(body));
  }, { times: 1 });
  const rejected = page.waitForResponse(registration);
  await click("Add a passkey");
  assert.equal((await (await rejected).json()).code, "DISCOVERABLE_PASSKEY_REQUIRED");
  assert.equal(await counter(), null);
  await cdp.send("WebAuthn.clearCredentials", { authenticatorId });
  await click("Add a passkey");
  await page.getByText(/1 passkey/).waitFor();
  const { credentials } = await cdp.send("WebAuthn.getCredentials", { authenticatorId });
  assert.equal(credentials[0].isResidentCredential, true);
  const registered = await counter();
  assert.notEqual(registered, null);
  await click("Sign out");
  await page.getByRole("heading", { name: "Sign in to Lalia" }).waitFor();
  await rejectWithoutUV("Use a passkey", "authentication");
  assert.equal(await counter(), registered);
  assert.equal(await db.prepare("SELECT COUNT(*) AS n FROM session").first("n"), 0);
  await click("Use a passkey");
  await identity.waitFor();
  assert.ok(await counter() > registered);
  const status = await page.evaluate(async () => (await fetch("/account/password", {
    method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ replace: true, discordSignIn: true, newPassword: "frost lantern cherry meadow" }),
  })).status);
  assert.equal(status, 403);
});
