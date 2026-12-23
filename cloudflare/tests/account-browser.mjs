// From cloudflare/ with playwright-core installed (tested with 1.50.0, Chromium 156):
// CHROMIUM=/path/to/chromium node --test tests/account-browser.mjs
import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import playwright from "playwright-core";
import { routeAccount } from "../account.mjs";

const origin = "http://localhost";
const user = { name: "Test Member", discordId: "123456789012345678", email: "member@example.test" };
const endpoint = "0123456789abcdef".repeat(4);
const ticket = "ab".repeat(32);
const nextTicket = "ef".repeat(32);
const nextEndpoint = "98".repeat(32);
const confirmDevice = "Get a code for this device";
const saved = page => page.evaluate(() => JSON.parse(sessionStorage.getItem("lalia.registration")));
const current = { id: "current", browser: "Chrome on Linux", current: true, createdAt: "2026-04-01T01:00:00Z" };
const other = { id: "other-session", browser: "Firefox on Android", current: false, createdAt: "2026-03-01T01:00:00Z" };
const assets = {
  "/register/open": "account.html",
  "/account": "account.html",
  "/account/native": "account.html",
  "/account/reset": "account.html",
  "/account/style.css": "account.css",
  "/account/client.js": "account-client.js",
};

let browser;
before(async () => { browser = await playwright.chromium.launch({ executablePath: process.env.CHROMIUM }); });
after(async () => { await browser?.close(); });

async function fixture(t) {
  const context = await browser.newContext({ serviceWorkers: "block" });
  t.after(() => context.close());
  const page = await context.newPage();
  const info = {
    google: true, mail: true, user: null, fresh: true, providers: ["discord"],
    googleAccounts: [], passkeys: [],
  };
  const options = new Map([
    ["/account/endpoints", { endpoints: [] }], ["/account/sessions", { sessions: [current] }],
  ]);
  const errors = [];
  let expectedPost;
  page.on("pageerror", error => errors.push(error.message));
  t.after(() => assert.deepEqual(errors, []));

  // Answer every request in memory. No server, provider, or worker is contacted.
  await context.route("**/*", route => {
    const request = route.request();
    const url = new URL(request.url());
    const path = url.pathname;
    if (url.origin === origin) {
      if (request.method() === "GET") {
        if (assets[path]) {
          return route.fulfill({ path: fileURLToPath(new URL(`../${assets[path]}`, import.meta.url)) });
        }
        if (path === "/account/info" && !url.search) return route.fulfill({ json: info });
        if (options.has(path)) return route.fulfill({ json: options.get(path) });
      } else if (request.method() === "POST" && path === "/account/info" && !url.search) {
        const requested = request.postDataJSON().ticket;
        const device = requested === ticket ? endpoint : requested === nextTicket ? nextEndpoint : null;
        return route.fulfill({ json: info.user ? { ...info, endpoint: device } : info });
      } else if (request.method() === "POST" && path === expectedPost) {
        expectedPost = undefined;
        if (path === "/account/recovery") return route.fulfill({ json: options.get(path) });
        if (path === "/register/confirm") {
          return route.fulfill({ body: "Device confirmed", contentType: "text/plain" });
        }
        // Simulate returning from the provider directly to the requested callback.
        return route.fulfill({ json: { url: request.postDataJSON().callbackURL } });
      }
    }
    errors.push(`${request.method()} ${url}`);
    return route.abort();
  });

  const button = name => page.getByRole("button", { name, exact: true });
  const see = text => page.getByText(text, { exact: typeof text === "string" }).waitFor();
  const fill = (label, value) => page.locator("form:visible").getByLabel(label, { exact: true }).fill(value);
  async function submit(name, path, body, target = button(name)) {
    expectedPost = path;
    const [request] = await Promise.all([
      page.waitForRequest(request => request.method() === "POST"),
      target.click(),
    ]);
    assert.equal(request.url(), origin + path);
    assert.equal(request.headers().origin, origin);
    if (body) assert.deepEqual(request.postDataJSON(), body);
    return request;
  }
  return { page, info, options, button, see, fill, submit };
}

test("native sign-in returns only the code, state and issuer to the initiating app", async t => {
  const context = await browser.newContext({ serviceWorkers: "block" });
  t.after(() => context.close());
  const page = await context.newPage();
  const issuer = "https://auth.wilk.dev";
  const redirect_uri = "http://127.0.0.1:49321/lalia";
  const state = "A".repeat(43), code_challenge = "B".repeat(42) + "A", code = "C".repeat(42) + "A";
  const params = new URLSearchParams({
    client_id: "lalia-linux", response_type: "code", state, redirect_uri, code_challenge, code_challenge_method: "S256",
  });
  const posts = [];
  let callback;
  await context.route("**/*", route => {
    const request = route.request();
    const url = new URL(request.url());
    if (url.origin + url.pathname === redirect_uri) {
      callback = url;
      return route.fulfill({ body: "Return to Lalia" });
    }
    if (url.origin !== issuer) return route.abort();
    if (url.pathname === "/account/info") return route.fulfill({ json: { user, recoveryFresh: true, inviteNetwork: endpoint } });
    const file = assets[url.pathname];
    if (file) return route.fulfill({ path: fileURLToPath(new URL(`../${file}`, import.meta.url)) });
    if (request.method() !== "POST") return route.abort();
    const body = request.postDataJSON();
    posts.push([url.pathname, body]);
    return route.fulfill({ json: body.callbackURL ? { url: body.callbackURL } : { code } });
  });
  const start = `${issuer}/account/native`;
  for (const invalid of ["?resume=missing", `#${params}&state=${state}`,
    `#${params}&service_account=unknown`, `#${params}&service_account=new&invitation=${endpoint}`,
    `#${params.toString().replace("127.0.0.1", "localhost")}`]) {
    await page.goto(start + invalid);
    await page.getByText(/Return to Lalia and try again/).waitFor();
  }
  await page.goto(`${start}#${params}`);
  const button = page.getByRole("button", { name: "Sign in with Discord" });
  await button.waitFor();
  assert.equal(page.url(), start);
  assert.deepEqual(posts, []);
  await button.click();
  await page.waitForURL(redirect_uri + "?**");
  assert.equal(posts.length, 2);
  assert.equal(posts[0][0], "/api/auth/sign-in/social");
  assert.match(posts[0][1].callbackURL, /^\/account\/native\?resume=[a-f0-9-]{36}$/);
  assert.equal(posts[0][1].errorCallbackURL, "/account/native");
  assert.deepEqual(posts[1], ["/account/recovery", {
    kind: "native_code", redirect_uri, code_challenge, code_challenge_method: "S256",
  }]);
  assert.deepEqual(Object.fromEntries(callback.searchParams), { code, state, iss: issuer });
  await page.goto(issuer + posts[0][1].callbackURL);
  await page.getByText(/Return to Lalia and try again/).waitFor();
  assert.equal(posts.length, 2);
  const digest = "d1".repeat(32);
  for (const confirm of [false, true]) {
    await page.goto(`${start}#${params}&invitation=${digest}`);
    await button.click();
    await page.getByText(user.discordId, { exact: true }).waitFor();
    await page.getByText(endpoint, { exact: true }).waitFor();
    assert.equal(posts.at(-1)[0], "/api/auth/sign-in/social");
    assert.ok(!JSON.stringify(posts.at(-1)).includes(digest));
    if (!confirm) {
      await page.getByRole("button", { name: "Cancel", exact: true }).click();
      await page.getByText(/Invitation cancelled/).waitFor();
      assert.equal(posts.length, 3);
    } else {
      await page.getByRole("button", { name: "Confirm invitation" }).click();
      await page.waitForURL(redirect_uri + "?**");
      assert.deepEqual(posts.at(-1)[1].invitation, { digest, network: endpoint, discordId: user.discordId });
    }
  }
  for (const service_account of ["new", nextEndpoint]) {
    await page.goto(`${start}#${params}&service_account=${service_account}`);
    await page.getByText("Set up a Lalia service").waitFor();
    await button.click();
    await page.getByText(user.discordId, { exact: true }).waitFor();
    await page.getByText(service_account === "new" ? /founder key/ : nextEndpoint).waitFor();
    assert.equal(posts.at(-1)[0], "/api/auth/sign-in/social");
    assert.ok(!JSON.stringify(posts.at(-1)).includes("service_account"));
    await page.getByRole("button", { name: "Confirm service setup" }).click();
    await page.waitForURL(redirect_uri + "?**");
    assert.deepEqual(posts.at(-1)[1].service, { service_account, network: endpoint, discordId: user.discordId });
    assert.deepEqual(Object.fromEntries(callback.searchParams), { code, state, iss: issuer });
  }
});

test("first admission via Discord, then link and use Google", async t => {
  const { page, info, see, button, submit } = await fixture(t);
  await page.goto(`${origin}/account?ticket=${ticket}&error=access_denied`);
  await see(/Could not sign in/);
  assert.match(new URL(page.url()).search, /^\?resume=[a-f0-9-]{36}$/);
  await see(/First time here.*Discord.*required role/);
  await see(/once you’ve added them/);
  info.user = user;
  const start = await submit("Continue with Discord", "/api/auth/sign-in/social");
  const { callbackURL } = start.postDataJSON();
  assert.match(callbackURL, /^\/account\?resume=[a-f0-9-]{36}$/);
  assert.ok(!start.postData().includes(ticket));
  const social = { callbackURL, errorCallbackURL: callbackURL, disableRedirect: true };
  assert.deepEqual(start.postDataJSON(), { ...social, provider: "discord" });
  await see(user.name);
  await see(`Discord ID: ${user.discordId}`);
  info.providers.push("google");
  info.googleAccounts.push({ id: "link", accountId: "12345" });
  await submit("Link a Google account", "/api/auth/link-social", { ...social, provider: "google" });
  await see("Google ID: 12345");
  await see("Link another Google account");
  assert.equal(await button("Link a Google account").isVisible(), false);
  assert.equal((await saved(page)).ticket, ticket);
  info.user = null;
  await submit("Sign out", "/api/auth/sign-out", {});
  await see("Sign in to Lalia");
  assert.equal(await saved(page), null);
  assert.equal(page.url(), `${origin}/account`);
  info.user = user;
  await submit("Sign in with Google", "/api/auth/sign-in/social", {
    ...social, callbackURL: "/account", errorCallbackURL: "/account", provider: "google",
  });
  await see(user.name);
  assert.equal(await button(confirmDevice).isVisible(), false);
  await page.goto(origin + callbackURL);
  await see(/Device request expired/);
  assert.equal(await button(confirmDevice).isVisible(), false);
});

test("review and confirm a specific Google link, endpoint or all browser sessions", async t => {
  const { page, info, see, options, button, submit } = await fixture(t);
  info.user = user;
  info.googleAccounts = [{ id: "one", accountId: "123" }, { id: "two", accountId: "456" }];
  options.set("/account/endpoints", { endpoints: [endpoint] });
  await page.goto(`${origin}/account`);
  await see(endpoint);
  const unlink = page.getByRole("listitem").filter({ hasText: "Google ID: 456" }).getByRole("button");
  const dialogs = [];
  page.on("dialog", async dialog => {
    dialogs.push(dialog.message());
    if (dialogs.length === 1) await dialog.dismiss();
    else await dialog.accept();
  });
  await unlink.click();
  assert.equal(await button("Unlink Google account").count(), 2);
  info.googleAccounts.pop();
  await submit("Unlink Google account", "/account/unlink-google", { id: "two" }, unlink);
  await unlink.waitFor({ state: "hidden" });
  await see("Google ID: 123");
  await see(endpoint);
  options.set("/account/endpoints", { endpoints: [] });
  await submit("Remove endpoint", "/account/remove-endpoint", { endpoint });
  await see("No registered endpoints.");
  await see(user.name);
  await page.goto(`${origin}/account#ticket=${ticket}`);
  await see(endpoint);
  assert.equal((await saved(page)).ticket, ticket);
  info.user = null;
  await submit("Sign out of all sessions", "/api/auth/revoke-sessions", {});
  await see("Sign in to Lalia");
  assert.equal(await saved(page), null);
  assert.equal(page.url(), `${origin}/account`);
  assert.equal(dialogs.length, 4);
  assert.match(dialogs[0], /Google ID: 456/);
  assert.match(dialogs[0], /all other browser sessions/);
  assert.equal(dialogs[1], dialogs[0]);
  assert.ok(dialogs[2].includes(endpoint));
  assert.match(dialogs[3], /including this browser/);
  assert.match(dialogs[3], /pending device codes/);
});

test("a truncated session list warns about omitted sessions even without the current browser", async t => {
  const { page, info, options, see, button } = await fixture(t);
  info.user = user;
  options.set("/account/sessions", { sessions: [other, { ...other, id: "second" }], hasMore: true });
  await page.goto(`${origin}/account`);
  await see(/Showing only the 2 most recent sessions.*include older ones/);
  assert.equal(await button("Sign out this session").count(), 2);
  assert.ok(await button("Sign out of all sessions").isEnabled());
});

test("partial sign-out all clears the handoff and reports the remaining device risk", async t => {
  const { page, info, see, button } = await fixture(t);
  info.user = user;
  const message = "All sessions signed out. Pending device codes may still work.";
  await page.route(`${origin}/api/auth/revoke-sessions`, route => route.fulfill({
    status: 503, json: { error: "codes_not_cancelled", message },
  }));
  await page.goto(`${origin}/register/open#ticket=${ticket}`);
  await see(endpoint);
  page.once("dialog", dialog => dialog.accept());
  await button("Sign out of all sessions").click();
  await see(message);
  assert.equal(await saved(page), null);
  assert.equal(page.url(), `${origin}/account`);
  assert.equal(await button(confirmDevice).isVisible(), false);
  assert.equal(await button("Sign out").isVisible(), false);
});

test("review browser sign-ins and confirm ending just the selected other session", async t => {
  const { page, info, options, button, see, submit } = await fixture(t);
  info.user = user;
  const sessions = [current, other, { ...other, id: "tablet", browser: "Safari on iPad" }];
  options.set("/account/sessions", { sessions });
  await page.goto(`${origin}/account`);
  await see(/This session · Chrome on Linux · Signed in/);
  await see(/Firefox on Android · Signed in/);
  const title = "Sign out this session";
  assert.equal(await button(title).count(), 2);
  const target = page.getByRole("listitem").filter({ hasText: other.browser }).getByRole("button");
  page.once("dialog", dialog => dialog.dismiss());
  await target.click();
  assert.ok(await target.isEnabled());
  sessions.splice(1, 1);
  let message;
  page.once("dialog", dialog => {
    message = dialog.message();
    return dialog.accept();
  });
  await submit(title, "/account/revoke-session", { id: other.id }, target);
  assert.match(message, /Firefox on Android/);
  assert.match(message, /pending device codes/);
  await target.waitFor({ state: "hidden" });
  await see(/Safari on iPad/);
  assert.equal(await button(title).count(), 1);
});

test("stale members see their sign-ins and endpoints but must sign in again to make changes", async t => {
  const { page, info, options, see, button, submit } = await fixture(t);
  info.user = user;
  info.fresh = false;
  info.passkeys = [{ id: "old" }];
  info.googleAccounts = [{ id: "link", accountId: "456" }];
  options.set("/account/sessions", { sessions: [current, other] });
  options.set("/account/endpoints", { endpoints: ["aa".repeat(32)] });
  await page.goto(`${origin}/account?ticket=${ticket}`);
  await see(/within the last 10 minutes/);
  await see(/reopen the device request/);
  await see(/Unnamed passkey/);
  await see("Google ID: 456");
  await see(/Firefox on Android/);
  await see("aa".repeat(32));
  for (const name of ["Get a code for this device", "Unlink Google account", "Link another Google account",
    "Add a passkey", "Delete passkey", "Add password sign-in", "Remove endpoint", "Sign out this session",
    "Sign out of all sessions"]) {
    assert.ok(await button(name).isDisabled(), name);
  }
  info.user = null;
  await submit("Sign out", "/api/auth/sign-out", {});
  await see("Sign in to Lalia");
  assert.equal(await saved(page), null);
  assert.equal(page.url(), `${origin}/account`);
  info.user = user;
  info.fresh = true;
  await submit("Continue with Discord", "/api/auth/sign-in/social");
  await see(user.name);
  assert.equal(await button(confirmDevice).isVisible(), false);
  await page.goto(`${origin}/register/open#ticket=${ticket}`);
  await see(endpoint);
});

test("an expired session during device confirmation returns a usable link with the original ticket", async t => {
  const { page, info, button, see, submit } = await fixture(t);
  info.user = user;
  await page.route(`${origin}/register/confirm`, async route => {
    const request = route.request();
    const result = await routeAccount(new Request(request.url(), {
      method: request.method(), headers: request.headers(), body: request.postData(),
    }), { PUBLIC_ORIGIN: origin }, {}, { api: { getSession: async () => null } });
    return route.fulfill({ status: result.status, headers: Object.fromEntries(result.headers), body: await result.text() });
  });
  await page.goto(`${origin}/account?ticket=${ticket}`);
  await see(endpoint);
  info.user = null;
  await button("Get a code for this device").click();
  await see(/Sign in again, then compare/);
  await page.getByRole("link", { name: "Return to your account" }).click();
  await see("Sign in to Lalia");
  assert.match(new URL(page.url()).search, /^\?resume=[a-f0-9-]{36}$/);
  info.user = user;
  await submit("Continue with Discord", "/api/auth/sign-in/social");
  await see(endpoint);
});

test("failed changes give a retry path and mid-page expiry disables further changes", async t => {
  const { page, info, options, button, see } = await fixture(t);
  info.user = user;
  info.googleAccounts = [{ id: "link", accountId: "456" }];
  options.set("/account/endpoints", { endpoints: [endpoint] });
  await page.route(`${origin}/account/sessions`, route => route.fulfill({ status: 503, json: {} }));
  const warning = "Sign-in changed. Sign out of all sessions below.";
  await page.route(`${origin}/account/unlink-google`, route => route.fulfill({
    status: 503, json: { error: "sessions_not_revoked", message: warning },
  }));
  await page.route(`${origin}/account/remove-endpoint`, route => route.fulfill({ status: 503, json: {} }));
  await page.route(`${origin}/api/auth/revoke-sessions`, route => route.fulfill({ status: 401, json: {} }));
  page.on("dialog", dialog => dialog.accept());
  await page.goto(`${origin}/account`);
  await see(/Could not load browser sessions/);
  await button("Unlink Google account").click();
  await see(warning);
  await button("Remove endpoint").click();
  await see(/Could not remove endpoint.*Reload/);
  await see(endpoint);
  assert.ok(await button("Remove endpoint").isEnabled());
  await button("Sign out of all sessions").click();
  await see(/within the last 10 minutes/);
  assert.ok(await button("Remove endpoint").isDisabled());
  assert.ok(await button("Sign out").isEnabled());
});

test("compare the device before submitting the ticket by same-origin form POST", async t => {
  const { page, info, see, button, submit } = await fixture(t);
  info.user = user;
  await page.goto(`${origin}/account?ticket=expired`);
  await see(/Device request expired/);
  assert.equal(await button(confirmDevice).isVisible(), false);
  const requests = [];
  page.on("request", request => requests.push(request.url()));
  await page.goto(`${origin}/register/open#ticket=${ticket}`);
  await see(endpoint);
  assert.match(new URL(page.url()).search, /^\?resume=[a-f0-9-]{36}$/);
  await page.reload();
  await see(/Compare this endpoint.*started registration yourself/);
  await see(endpoint);
  assert.ok(!(await page.content()).includes(ticket));
  const request = await submit(confirmDevice, "/register/confirm", { ticket });
  assert.ok(request.isNavigationRequest());
  assert.equal(request.headers()["content-type"], "application/x-www-form-urlencoded");
  await see("Device confirmed");
  assert.equal(await saved(page), null);
  assert.ok(requests.every(url => !url.includes(ticket)), JSON.stringify(requests));
});

test("same-tab links replace the account view and the previously reviewed device", async t => {
  const { page, info, see, submit } = await fixture(t);
  info.user = user;
  const urls = [];
  page.on("request", request => urls.push(request.url()));
  await page.goto(`${origin}/account`);
  await see(user.name);
  await page.goto(`${origin}/account#ticket=${ticket}`);
  await see(endpoint);
  const first = page.url();
  assert.match(first, /\/account\?resume=[a-f0-9-]{36}$/);
  await page.goto(`${first}#ticket=${nextTicket}`);
  await see(nextEndpoint);
  assert.match(page.url(), /\/account\?resume=[a-f0-9-]{36}$/);
  assert.notEqual(page.url(), first);
  assert.equal(await page.getByText(endpoint).count(), 0);
  assert.ok(!(await page.content()).includes(nextTicket));
  await submit(confirmDevice, "/register/confirm", { ticket: nextTicket });
  await see("Device confirmed");
  assert.equal(await saved(page), null);
  assert.ok(urls.every(url => !url.includes(ticket) && !url.includes(nextTicket)));
});

test("a new fragment supersedes an outstanding OAuth redirect and its old callback", async t => {
  const { page, info, button, see, submit } = await fixture(t);
  const pending = Promise.withResolvers();
  await page.route(`${origin}/api/auth/sign-in/social`, route => pending.resolve(route), { times: 1 });
  await page.goto(`${origin}/account?ticket=${ticket}`);
  await button("Continue with Discord").click();
  const old = await pending.promise;
  const { callbackURL } = old.request().postDataJSON();
  await page.goto(`${origin}${callbackURL}#ticket=${nextTicket}`);
  await page.waitForURL(url => url.searchParams.has("resume") && url.pathname + url.search !== callbackURL);
  await old.fulfill({ json: { url: callbackURL } });
  await see("Sign in to Lalia");
  info.user = user;
  const login = await submit("Continue with Discord", "/api/auth/sign-in/social");
  assert.notEqual(login.postDataJSON().callbackURL, callbackURL);
  assert.ok(!login.postData().includes(nextTicket));
  await see(nextEndpoint);
  const active = page.url();
  await page.goto(origin + callbackURL);
  await see(/Device request expired/);
  assert.equal(await button(confirmDevice).isVisible(), false);
  await page.goto(active);
  await see(nextEndpoint);
});

test("a late device lookup cannot replace the new endpoint or its confirmation", async t => {
  const { page, info, see, submit } = await fixture(t);
  info.user = user;
  const pending = Promise.withResolvers();
  await page.route(`${origin}/account/info`, route => pending.resolve(route), { times: 1 });
  await page.goto(`${origin}/register/open#ticket=${ticket}`);
  const old = await pending.promise;
  assert.deepEqual(old.request().postDataJSON(), { ticket });
  await page.goto(`${page.url()}#ticket=${nextTicket}`);
  await see(nextEndpoint);
  await old.fulfill({ json: { ...info, endpoint } });
  await submit(confirmDevice, "/register/confirm", { ticket: nextTicket });
  await see("Device confirmed");
});

test("only definitive expiry discards the resume data before confirmation", async t => {
  const { page, info, see, button } = await fixture(t);
  info.user = user;
  await page.route(`${origin}/account/info`, route => route.fulfill({ status: 503, json: {} }), { times: 1 });
  await page.goto(`${origin}/register/open#ticket=${ticket}`);
  await see(/Reload to try again/);
  const { until } = await saved(page);
  await page.reload();
  await see(endpoint);
  await page.clock.setFixedTime(new Date(until));
  await page.reload();
  await see(/Device request expired/);
  assert.equal(await saved(page), null);
  assert.equal(await button(confirmDevice).isVisible(), false);
  await page.goto(`${origin}/account?ticket=${"de".repeat(32)}`);
  await see(/Device request expired/);
  assert.equal(await saved(page), null);
  assert.equal(await button(confirmDevice).isVisible(), false);
});

test("an idle device review expires without requiring navigation", async t => {
  const { page, info, see, button } = await fixture(t);
  info.user = user;
  await page.clock.install();
  await page.goto(`${origin}/register/open#ticket=${ticket}`);
  await see(endpoint);
  await page.clock.fastForward(600000);
  await see(/Device request expired/);
  assert.equal(await saved(page), null);
  assert.equal(await button(confirmDevice).isVisible(), false);
  assert.equal(page.url(), `${origin}/account`);
});

test("a malformed replacement fragment retires the previous device", async t => {
  const { page, info, see, button } = await fixture(t);
  info.user = user;
  await page.goto(`${origin}/register/open#ticket=${ticket}`);
  await see(endpoint);
  await page.goto(`${page.url()}#ticket=${nextTicket}&ticket=${ticket}`);
  await see(/Device request expired/);
  assert.equal(await saved(page), null);
  assert.equal(await button(confirmDevice).isVisible(), false);
  assert.equal(page.url(), `${origin}/account`);
});

test("a late list of pending codes cannot switch the issuance being cancelled", async t => {
  const { page, info, options, see, submit } = await fixture(t);
  info.user = user;
  const listing = Promise.withResolvers();
  await page.route(`${origin}/account/endpoints`, route => listing.resolve(route), { times: 1 });
  await page.goto(`${origin}/account`);
  const old = await listing.promise;
  const confirmation = "cd".repeat(32);
  const pending = [{ endpoint, confirmation, deadline: Date.now() + 120000 }];
  options.set("/account/endpoints", { endpoints: [], pending });
  await page.goto(`${origin}/account#ticket=${nextTicket}`);
  await see(nextEndpoint);
  await see("Pending device codes");
  await see(new RegExp(`${endpoint} · Expires`));
  await old.fulfill({ json: {
    endpoints: [], pending: [{ ...pending[0], confirmation: "11".repeat(32) }],
  } });
  const dialogs = [];
  page.on("dialog", dialog => {
    dialogs.push(dialog.message());
    return dialog.accept();
  });
  pending.pop();
  await submit("Cancel code", "/account/cancel-code", { endpoint, confirmation });
  assert.ok(dialogs[0].includes(endpoint));
  await page.locator("#pending").waitFor({ state: "hidden" });
  await see(nextEndpoint);
});

test("ambiguous device requests never show the code form", async t => {
  const { page, info, button, see } = await fixture(t);
  info.user = user;
  for (const suffix of [`?ticket=${ticket}#ticket=${ticket}`, `#ticket=${ticket}&ticket=${ticket}`,
    `?ticket=${ticket}&ticket=${ticket}`, "#ticket=bad"]) {
    await page.goto(`${origin}/register/open${suffix}`);
    await see(/Device request expired/);
    assert.equal(await button("Get a code for this device").isVisible(), false);
    assert.equal(page.url(), `${origin}/account`);
  }
});

test("password sign-in offers other methods only when the burst budget is not exhausted", async t => {
  const { page, info, see, button, fill, submit } = await fixture(t);
  let headers = { "Retry-After": "10" };
  await page.route("**/api/auth/sign-in/username", route => route.fulfill({ status: 429, headers }));
  await page.goto(`${origin}/account`);
  await fill("Username", "testmember");
  await fill("Password", "test password");
  await button("Sign in").click();
  await see("Too many requests. Wait 10 seconds and try again.");
  for (const [retry, advice] of [["300", "in five minutes"], ["86400", "in a day"], [null, "later"]]) {
    headers = retry ? { "Retry-After": retry } : {};
    await button("Sign in").click();
    await see(new RegExp(`Too many password sign-in attempts.*Discord.*passkey.*try again ${advice}`));
  }
  assert.ok(await button("Use a passkey").isEnabled());
  info.user = user;
  await submit("Continue with Discord", "/api/auth/sign-in/social");
  await see(user.name);
});

test("set up a password, request a reset, then sign in by username", async t => {
  const { page, info, see, button, fill, submit } = await fixture(t);
  const username = "testmember";
  const password = "new test password";
  info.user = user;
  await page.goto(`${origin}/account`);
  await see(`Reset links will go to ${user.email}.`);
  await see(/Adding password sign-in.*all other browser sessions/);
  await fill("Unique username", username);
  await fill("New password", "first test password");
  info.user = { ...user, username };
  info.providers.push("credential");
  await submit("Add password sign-in", "/account/password", { username, newPassword: "first test password" });
  await see(`Username: ${username}`);
  assert.equal(await button("Add password sign-in").isVisible(), false);
  const member = info.user;
  info.user = null;
  await submit("Sign out", "/api/auth/sign-out", {});
  await page.getByText("Forgot your password?").click();
  await fill("Verified account email", user.email);
  await submit("Email a reset link", "/api/auth/request-password-reset", { email: user.email });
  await see(/If that email is eligible/);
  await page.goto(`${origin}/account/reset#test%2Btoken`);
  await see("Reset your password");
  assert.equal(page.url(), `${origin}/account/reset`);
  await fill("New password", password);
  await submit("Save password", "/api/auth/reset-password", { token: "test+token", newPassword: password });
  await see("Password changed. Sign in to continue.");
  await fill("Username", username);
  await fill("Password", password);
  info.user = member;
  await submit("Sign in", "/api/auth/sign-in/username", { username, password });
  await see(`Username: ${username}`);
});

test("password replacement needs a fresh Discord sign-in and keeps the username", async t => {
  const { page, info, see, button, fill, submit } = await fixture(t);
  info.user = { ...user, username: "river" };
  info.providers.push("credential");
  await page.goto(`${origin}/account`);
  await see(/To change your password, sign out and sign in with Discord/);
  assert.equal(await button("Change password").isVisible(), false);
  info.canReplacePassword = true;
  await page.reload();
  await see("Username: river");
  await see(/Changing your password invalidates reset links.*all other browser sessions/);
  await page.locator("form:visible").getByText(/Use 15–128 characters/).waitFor();
  assert.equal(await page.getByLabel("Unique username").isVisible(), false);
  const newPassword = "blue walnut shadow chestnut";
  await fill("New password", newPassword);
  await submit("Change password", "/account/password", { replace: true, newPassword });
  await see("Password changed. Other browser sessions have been signed out.");
  await see("Username: river");
});

test("an invalid reset fragment is removed even if decoding fails", async t => {
  const { page, button } = await fixture(t);
  await page.goto(`${origin}/account/reset#bad%XX`);
  await page.getByRole("status").filter({ hasNotText: "Checking" }).waitFor();
  assert.equal(page.url(), `${origin}/account/reset`);
  assert.equal(await button("Save password").isVisible(), false);
});

const recoveryPath = "/account/recovery";
const recoveryPage = `${origin}/account#recovery`;
const service = "af".repeat(32);
const challenge = { service, nonce: "bd".repeat(32), signature: "ca".repeat(64) };
const receipt = {
  network: "10".repeat(32), root: "20".repeat(32), revision: "30".repeat(32),
  service, link: "40".repeat(32), signature: "da".repeat(64),
};
const signup = { ...receipt, nonce: challenge.nonce, signature: "ef".repeat(64) };
const getChallenge = "Get sign-up challenge";
const linkRecovery = "Link recovery to Discord";
const signupLabel = "Signed sign-up request JSON";

test("Discord-linked recovery requires an enabled service and a fresh Discord login", async t => {
  const { page, info, button, see, submit } = await fixture(t);
  info.user = user;
  await page.goto(recoveryPage);
  await see(user.name);
  const heading = page.getByRole("heading", { name: "Discord-linked recovery" });
  assert.ok(!await heading.isVisible());
  info.recoveryService = service.toUpperCase();
  info.recoveryFresh = true;
  await page.reload();
  await see(user.name);
  assert.ok(!await heading.isVisible());
  info.recoveryService = service;
  info.recoveryFresh = false;
  await page.reload();
  await see(/Sign out and sign in again with Discord to link recovery/);
  await see("Sign out and sign in again with Discord to manage your devices.");
  assert.ok(!await button("Manage devices").isVisible());
  assert.ok(!await button(getChallenge).isVisible());
  assert.ok(!await page.getByLabel(signupLabel).isVisible());
  assert.ok(!await button(reviewCancellation).isVisible());
  assert.ok(!await button(reviewReplacement).isVisible());
  assert.ok(!await button(reviewCatchUp).isVisible());
  assert.ok(await button("Add a passkey").isEnabled());
  info.user = null;
  await submit("Sign out", "/api/auth/sign-out", {});
  await see("Sign in to Lalia");
  await page.goto(recoveryPage);
  await see(/To link recovery, manage a code replacement or catch up an enrolled device, sign in with your own Discord account/);
  assert.ok(!await button(getChallenge).isVisible());
  assert.ok(await page.getByText("Forgot your password?").isVisible());
  info.user = user;
  info.recoveryFresh = true;
  await submit("Continue with Discord", "/api/auth/sign-in/social");
  await see(getChallenge);
  assert.ok(await button("Manage devices").isVisible());
});

test("device management survives signing out for a fresh Discord login", async t => {
  const { page, info, see, submit } = await fixture(t);
  Object.assign(info, { user, recoveryService: service, recoveryFresh: false });
  await page.goto(`${origin}/account#devices`);
  await see("Sign out and sign in again with Discord to manage your devices.");
  info.user = null;
  await submit("Sign out", "/api/auth/sign-out", {});
  await see("Sign in to Lalia");
  assert.equal(page.url(), `${origin}/account#devices`);
  const callbackURL = "/account#devices";
  await submit("Continue with Discord", "/api/auth/sign-in/social", {
    provider: "discord", callbackURL, errorCallbackURL: callbackURL, disableRedirect: true,
  });
});

test("a device link lists accounts without approving any removal, including on later pages", async t => {
  const { page, info, see, button } = await fixture(t);
  Object.assign(info, { user, recoveryService: service, recoveryFresh: true });
  const scope = { network: ticket, account: endpoint };
  const other = { network: nextTicket, account: nextEndpoint };
  const after = scope.network + scope.account;
  const requests = [];
  await page.route(`${origin}${recoveryPath}`, route => {
    const body = route.request().postDataJSON();
    requests.push(body);
    const json = body.kind === "linked_accounts"
      ? body.after === "" ? { accounts: [scope], after } : { accounts: [other], after: null }
      : { ...scope, tip: nextTicket, devices: [{ device: ticket, endpoint, witnesses: 0, signup: true }] };
    return route.fulfill({ json });
  });
  await page.goto(`${origin}/account#devices`);
  await see(endpoint);
  await button("Show more networks").click();
  await see(`Unable to check network ${other.network}. Reload to try again.`);
  assert.equal(await button("Remove device").count(), 1);
  assert.ok(!await button("Show more networks").isVisible());
  assert.deepEqual(requests, [
    { kind: "linked_accounts", after: "" }, { kind: "devices", ...scope },
    { kind: "linked_accounts", after }, { kind: "devices", ...other },
  ]);
});

test("the founder replaces the reviewed always-on choices with exact sorted installation IDs", async t => {
  const { page, info, see, button } = await fixture(t);
  Object.assign(info, { user, recoveryService: service, recoveryFresh: true });
  const scope = { network: ticket, account: endpoint };
  const devices = ["01".repeat(32), "02".repeat(32)];
  const changes = [];
  await page.route(`${origin}${recoveryPath}`, route => {
    const body = route.request().postDataJSON();
    if (body.kind === "linked_accounts") return route.fulfill({ json: { accounts: [scope], after: null } });
    if (body.kind === "placement") {
      changes.push(body);
      return route.fulfill({ json: { tip: ticket, devices } });
    }
    return route.fulfill({ json: { ...scope, devices: [], tip: changes.length ? ticket : nextTicket,
      placement: { conflict: !changes.length, choices: [
        { device: devices[1], endpoint: nextEndpoint, selected: true },
        { device: devices[0], endpoint: service, selected: !!changes.length },
      ] } } });
  });
  await page.goto(`${origin}/account#devices`);
  await see(/Choices disagree/);
  assert.ok(await page.getByRole("checkbox", { name: nextEndpoint }).isChecked());
  await page.getByRole("checkbox", { name: service }).check();
  assert.deepEqual(changes, []);
  await button("Save always-on choices").click();
  await see(/Always-on choices saved/);
  assert.deepEqual(changes, [{ kind: "placement", ...scope, request: { ...scope, tip: nextTicket, devices } }]);
  assert.ok(await button("Save always-on choices").isDisabled());
});

test("sign-up exchanges only public JSON with consent for this request and Discord ID", async t => {
  const { page, info, button, options, see, fill, submit } = await fixture(t);
  Object.assign(info, { user, recoveryService: service, recoveryFresh: true });
  const urls = [];
  page.on("request", request => urls.push(request.url()));
  await page.goto(recoveryPage);
  await see("Never enter a recovery code in this browser.");
  await see(/Don’t paste anyone else’s request/);
  const consent = page.getByRole("checkbox", { name: new RegExp(`my own Lalia.*${user.discordId}`) });
  options.set(recoveryPath, challenge);
  await submit(getChallenge, recoveryPath, { kind: "challenge" });
  const output = page.getByLabel("Public challenge JSON");
  await output.waitFor();
  assert.ok(!await output.isEditable());
  assert.deepEqual(JSON.parse(await output.inputValue()), challenge);
  await consent.check();
  await fill(signupLabel, JSON.stringify(signup, null, 2));
  assert.ok(!await consent.isChecked());
  await button(linkRecovery).click();
  assert.ok(await consent.evaluate(element => element.validity.valueMissing));
  await consent.check();
  options.set(recoveryPath, receipt);
  await submit(linkRecovery, recoveryPath, { kind: "enroll", body: signup });
  await see("Recovery linked.");
  const result = page.getByLabel("Public receipt JSON");
  assert.ok(!await result.isEditable());
  assert.deepEqual(JSON.parse(await result.inputValue()), receipt);
  assert.equal(page.url(), recoveryPage);
  assert.ok(urls.every(url => !new URL(url).search && !new URL(url).hash));
  assert.deepEqual(await page.evaluate(() => [sessionStorage.length, localStorage.length]), [0, 0]);
});

test("invalid or extra sign-up fields never leave the browser", async t => {
  const { page, info, button, fill, see } = await fixture(t);
  Object.assign(info, { user, recoveryService: service, recoveryFresh: true });
  await page.goto(recoveryPage);
  const code = "1234-".repeat(13) + "1234";
  for (const value of [
    code, JSON.stringify({ ...signup, code }), JSON.stringify(receipt),
    JSON.stringify({ ...signup, service: endpoint }), JSON.stringify({ ...signup, nonce: [signup.nonce] }),
    JSON.stringify({ ...signup, signature: signup.signature.toUpperCase() }),
    `{"root":"${endpoint}",${JSON.stringify(signup).slice(1)}`,
  ]) {
    await fill(signupLabel, value);
    await page.getByRole("checkbox").check();
    await button(linkRecovery).click();
    await see(/Paste only the signed sign-up request/);
    assert.equal(await page.getByLabel(signupLabel).inputValue(), "");
  }
});

test("a lost receipt can be retrieved after fresh login without a new challenge", async t => {
  const { page, info, options, see, button, fill, submit } = await fixture(t);
  Object.assign(info, { user, recoveryService: service, recoveryFresh: true });
  await page.goto(recoveryPage);
  await see(/exact original signed request/);
  await fill(signupLabel, JSON.stringify(signup));
  await page.getByRole("checkbox").check();
  await page.route(origin + recoveryPath, route => route.fulfill({
    status: 409, json: { error: "already_linked_to_different_discord" },
  }), { times: 1 });
  await button(linkRecovery).click();
  await see(/already linked to a different Discord account/);
  assert.ok(!await page.getByLabel("Public receipt JSON").isVisible());
  info.user = null;
  await submit("Sign out", "/api/auth/sign-out", {});
  await see("Sign in to Lalia");
  info.user = user;
  await submit("Continue with Discord", "/api/auth/sign-in/social");
  await see(linkRecovery);
  assert.equal(await page.getByLabel(signupLabel).inputValue(), "");
  assert.ok(!await page.getByRole("checkbox").isChecked());
  await fill(signupLabel, JSON.stringify(signup));
  await page.getByRole("checkbox").check();
  options.set(recoveryPath, { ...receipt, link: endpoint });
  await submit(linkRecovery, recoveryPath, { kind: "enroll", body: signup });
  await see(/Receipt does not match/);
  assert.ok(!await page.getByLabel("Public receipt JSON").isVisible());
  options.set(recoveryPath, receipt);
  await submit(linkRecovery, recoveryPath, { kind: "enroll", body: signup });
  await see("Recovery linked.");
  assert.deepEqual(JSON.parse(await page.getByLabel("Public receipt JSON").inputValue()), receipt);
});

const reviewCancellation = "Review cancellation";
const confirmCancellation = "Confirm cancellation";
const cancelLabel = "Device-signed cancellation JSON";
const statusLabel = "Current signed status JSON";
const target = {
  network: endpoint, account: nextEndpoint, authority: "ab".repeat(32), device: "ca".repeat(32),
  tip: "10".repeat(32), signer: "11".repeat(32), root: "0".repeat(64), replacement: "12".repeat(32),
  recipient: "13".repeat(32), wraps: "14".repeat(32), attempt: 3,
};
const operation = {
  kind: "cancel", by: "signed_in_device", request: target, device: "de".repeat(32), signature: "af".repeat(64),
};
const scope = { network: target.network, account: target.account };
const readAttempt = { kind: "status", ...scope, authority: target.authority };
const applyCancellation = { kind: "apply", ...scope, operation, proof: null };
const started = Date.UTC(2026, 10, 21);
const pending = {
  row: {
    ...scope, authority: target.authority, device: target.device, attempt: target.attempt,
    replacement: target.replacement, binding: "bc".repeat(32), authorizer: "active_paired",
    phase: "pending", started, changed: started, eligible: started + 14 * 86400000,
  },
  signature: "15".repeat(64),
};
const evidence = {
  request: Object.fromEntries(Object.entries(target).reverse()), pending,
  begin: { device: "16".repeat(64), replacement: "17".repeat(64) },
};
const cancelled = {
  row: { ...pending.row, phase: "cancelled", by: operation.by, changed: started + 1000 },
  signature: "18".repeat(64),
};

async function recoveryFixture(t) {
  const browser = await fixture(t);
  const { page, info } = browser;
  Object.assign(info, { user, recoveryService: service, recoveryFresh: true });
  const posts = [];
  const replies = [];
  await page.route(origin + recoveryPath, route => {
    const request = route.request();
    posts.push(request.postDataJSON());
    const reply = replies.shift();
    return reply ? route.fulfill(reply) : route.abort();
  });
  await page.goto(recoveryPage);
  return { ...browser, posts, replies };
}

async function cancellationFixture(t) {
  const browser = await recoveryFixture(t);
  await browser.fill(cancelLabel, JSON.stringify(operation, null, 2));
  return browser;
}

test("review sends only scope; confirmation sends the reviewed device operation then reads signed status", async t => {
  const { page, button, fill, see, posts, replies } = await cancellationFixture(t);
  const result = page.getByLabel(statusLabel);
  const confirm = button(confirmCancellation);
  assert.ok(!await confirm.isVisible());
  replies.push({ json: { latest: pending, evidence } });
  await button(reviewCancellation).click();
  await confirm.waitFor();
  await see(String(target.attempt));
  await see(target.device);
  await see(operation.device);
  await see(pending.row.binding);
  await see(new Date(started).toISOString());
  await see(new Date(pending.row.eligible).toISOString());
  assert.deepEqual(posts, [readAttempt]);
  assert.ok(!await result.isVisible());
  await fill(cancelLabel, JSON.stringify({ ...operation, device: ticket }));
  assert.ok(!await confirm.isVisible());
  await fill(cancelLabel, JSON.stringify(operation));
  replies.push({ json: { latest: pending, evidence } });
  await button(reviewCancellation).click();
  await confirm.waitFor();
  const current = { latest: cancelled, evidence };
  replies.push({ json: cancelled }, { json: current });
  await confirm.click();
  await see(/service reports this attempt was cancelled/);
  assert.deepEqual(posts, [readAttempt, readAttempt, applyCancellation, readAttempt]);
  assert.deepEqual(JSON.parse(await result.inputValue()), current);
  assert.ok(!await result.isEditable());
  assert.ok(!await confirm.isVisible());
  await fill(cancelLabel, "");
  assert.ok(!await result.isVisible());
  assert.ok(!await page.getByText(/service reports this attempt was cancelled/).isVisible());
  assert.equal(page.url(), recoveryPage);
  assert.deepEqual(await page.evaluate(() => [sessionStorage.length, localStorage.length]), [0, 0]);
});

test("only exact device cancellations leave the browser, even for review", async t => {
  const { button, fill, see, posts } = await cancellationFixture(t);
  const raw = JSON.stringify(operation);
  for (const value of [
    "1234-".repeat(13) + "1234", { ...operation, by: "old_code" }, { ...operation, kind: "begin" },
    { ...operation, device: [operation.device] }, { ...operation, signature: operation.signature.toUpperCase() },
    { ...operation, code: "secret" }, { ...operation, request: { ...target, code: "secret" } },
    { ...operation, request: { ...target, wraps: null } }, { ...operation, request: { ...target, attempt: 0 } },
    { ...operation, request: { ...target, attempt: Number.MAX_SAFE_INTEGER + 1 } },
    raw.replace('"attempt":3', '"attempt":3.0'), raw.replace('"tip":', '"tip":"hidden","tip":'),
  ]) {
    await fill(cancelLabel, typeof value === "string" ? value : JSON.stringify(value));
    await button(reviewCancellation).click();
    await see(/Paste only the device-signed cancellation/);
  }
  assert.deepEqual(posts, []);
});

test("review refuses stale or mismatched evidence and retrieves an already cancelled attempt without applying", async t => {
  const { page, button, see, posts, replies } = await cancellationFixture(t);
  for (const json of [
    { latest: null, evidence: null },
    { latest: pending, evidence: { ...evidence, request: { ...target, tip: ticket } } },
    { latest: cancelled, evidence: { ...evidence, request: { ...target, attempt: 4 } } },
    { latest: { ...pending, row: { ...pending.row, attempt: 4 } }, evidence },
    { latest: { ...pending, row: { ...pending.row, phase: "finalized" } }, evidence },
    { latest: { ...cancelled, row: { ...cancelled.row, binding: ticket } }, evidence },
  ]) {
    replies.push({ json });
    await button(reviewCancellation).click();
    await see(/No matching pending or cancelled attempt/);
    assert.ok(!await button(confirmCancellation).isVisible());
    assert.ok(!await page.getByLabel(statusLabel).isVisible());
  }
  const current = { latest: cancelled, evidence };
  replies.push({ json: current });
  await button(reviewCancellation).click();
  await see(/already cancelled/);
  assert.deepEqual(JSON.parse(await page.getByLabel(statusLabel).inputValue()), current);
  assert.ok(!await button(confirmCancellation).isVisible());
  for (const post of posts) assert.deepEqual(post, readAttempt);
});

test("a spent login or a changed status after apply requires a new review", async t => {
  const { page, button, see, posts, replies } = await cancellationFixture(t);
  const waiting = { json: { latest: pending, evidence } };
  replies.push(waiting, { status: 403, json: { error: "unavailable" } });
  await button(reviewCancellation).click();
  await button(confirmCancellation).click();
  await see(/Cancellation not confirmed.*sign in again with Discord/);
  assert.deepEqual(posts, [readAttempt, applyCancellation]);
  assert.ok(!await button(confirmCancellation).isVisible());
  assert.ok(!await page.getByLabel(statusLabel).isVisible());
  replies.push(waiting, { json: cancelled }, waiting);
  await button(reviewCancellation).click();
  await button(confirmCancellation).click();
  await see(/Current status does not confirm this cancellation/);
  assert.deepEqual(posts, [readAttempt, applyCancellation, readAttempt, applyCancellation, readAttempt]);
  assert.ok(!await button(confirmCancellation).isVisible());
  assert.ok(!await page.getByLabel(statusLabel).isVisible());
});

const reviewReplacement = "Review replacement locally";
const shareDirectory = "Share directory and check status";
const startWait = "Start replacement wait";
const approve = "Confirm final approval";
const replacementLabel = "Signed replacement request JSON";
const replacementStatus = "Signed replacement status JSON";
const genesis = [...Buffer.from(scope.network, "hex")];
const id = n => Array(32).fill(n);
const device = { incarnation: id(1), endpoint: id(2), signing_key: id(3), wire: [1, 2, 3] };
const initial = { root: id(4), record: [0, 255], devices: [device] };
const pairing = {
  id: id(7), issuers: [id(8)], parents: [genesis], wire: [127],
  action: { Device: { device: id(9), request: { ...device, recipient: id(10) } } },
};
const proof = {
  pin: { genesis, network: id(5), safe_conversation: id(6), initial_key: initial.root },
  directory: { initial, genesis: [1, 2, 3], changes: [pairing] }, frontier: [pairing.id],
};
const advance = { kind: "advance", ...scope, membership: scope.network, proof };
const finalize = { device: "19".repeat(64), replacement: "1a".repeat(64) };
const finalized = {
  row: { ...pending.row, phase: "finalized", changed: pending.row.eligible },
  signature: "1b".repeat(64),
};
const finalStatus = { latest: finalized, evidence: { ...evidence, finalize, finalized } };
const pendingStatus = { latest: pending, evidence };
const packageFor = operation => ({ ...scope, membership: scope.network, proof, operation });
const start = packageFor({ kind: "begin", request: target, signatures: evidence.begin });
const finish = packageFor({ kind: "finalize", request: target, signatures: finalize });
const token = { resume: crypto.randomUUID() };

const scopeLabel = "Network and account JSON";
const reviewCatchUp = "Review IDs locally";
const confirmCatchUp = "Send IDs and get saved directory";
const directoryLabel = "Saved directory JSON";
const savedDirectory = { pin: proof.pin, directory: proof.directory };
const catchUp = { kind: "catch_up", ...scope };

test("a failed directory check offers catch-up with local review and separate consent", async t => {
  const { page, fill, see, button, posts, replies } = await recoveryFixture(t);
  await fill(replacementLabel, JSON.stringify(start));
  await button(reviewReplacement).click();
  replies.push({ status: 403, json: { error: "unavailable" } });
  await button(shareDirectory).click();
  await see(/Directory check incomplete/);
  assert.ok(!await button(startWait).isVisible());
  await page.getByRole("link", { name: "get the saved directory" }).click();
  await see("lalia-peer DIR network replacement-scope");
  const confirm = button(confirmCatchUp);
  await fill(scopeLabel, JSON.stringify(scope, null, 2));
  await button(reviewCatchUp).click();
  const review = page.locator("#catch-up-review");
  await review.getByText(scope.network).waitFor();
  await review.getByText(scope.account).waitFor();
  await see(new RegExp(`Send these IDs.*${user.discordId}.*membership history`));
  assert.deepEqual(posts, [advance]);
  await fill(scopeLabel, JSON.stringify({ ...scope, network: nextTicket }));
  assert.ok(!await confirm.isVisible());
  await fill(scopeLabel, JSON.stringify(scope));
  await button(reviewCatchUp).click();
  replies.push({ json: savedDirectory });
  await confirm.click();
  await see("lalia-peer DIR network merge-replacement-view FILE");
  const result = page.getByLabel(directoryLabel);
  assert.ok(!await result.isEditable());
  assert.deepEqual(JSON.parse(await result.inputValue()), savedDirectory);
  assert.ok(!await confirm.isVisible());
  assert.deepEqual(posts, [advance, catchUp]);
  assert.equal(page.url(), `${origin}/account#catch-up`);
  assert.deepEqual(await page.evaluate(() => [sessionStorage.length, localStorage.length]), [0, 0]);
  await button("Clear directory and IDs").click();
  assert.ok(!await result.isVisible());
  assert.equal(await result.inputValue(), "");
  assert.equal(await page.getByLabel(scopeLabel).inputValue(), "");
});

test("catch-up refuses anything except the two public IDs before sending", async t => {
  const { page, button, fill, see, posts } = await recoveryFixture(t);
  const raw = JSON.stringify(scope);
  const code = "1234-".repeat(13) + "1234";
  for (const value of [
    code, { ...scope, code }, start, { account: scope.account }, { ...scope, account: [scope.account] },
    { ...scope, network: scope.network.toUpperCase() }, { ...scope, account: scope.account.slice(1) },
    raw.replace('"account":', '"account":"hidden","account":'),
  ]) {
    await fill(scopeLabel, typeof value === "string" ? value : JSON.stringify(value));
    await button(reviewCatchUp).click();
    await see(/Paste only the network and account JSON/);
    assert.ok(!await button(confirmCatchUp).isVisible());
    assert.equal(await page.getByLabel(scopeLabel).inputValue(), "");
  }
  assert.deepEqual(posts, []);
});

test("catch-up clears previous results and rejects mismatched or malformed directories", async t => {
  const { page, button, fill, see, posts, replies } = await recoveryFixture(t);
  const result = page.getByLabel(directoryLabel);
  await fill(scopeLabel, JSON.stringify(scope));
  async function fetchDirectory(reply) {
    await button(reviewCatchUp).click();
    assert.equal(await result.inputValue(), "");
    replies.push(reply);
    await button(confirmCatchUp).click();
  }
  await fetchDirectory({ json: savedDirectory });
  await result.waitFor();
  await fill(scopeLabel, JSON.stringify(scope, null, 2));
  assert.equal(await result.inputValue(), "");
  assert.ok(!await result.isVisible());
  await fetchDirectory({ json: savedDirectory });
  await result.waitFor();
  for (const json of [
    proof, { ...savedDirectory, pin: { ...proof.pin, genesis: id(0) } },
    { ...savedDirectory, directory: { ...proof.directory, changes: [{ ...pairing, wire: [] }] } },
  ]) {
    await fetchDirectory({ json });
    await see(/Invalid directory for this network/);
    assert.ok(!await result.isVisible());
    assert.ok(!await button(confirmCatchUp).isVisible());
  }
  await fetchDirectory({ status: 403, json: { error: "unavailable" } });
  await see(/Saved directory unavailable.*linked Discord account/);
  assert.ok(!await result.isVisible());
  assert.ok(!await button(confirmCatchUp).isVisible());
  for (const post of posts) assert.deepEqual(post, catchUp);
});

test("catch-up shares the recovery controls lock and clears membership on sign-in expiry", async t => {
  const { page, button, fill, see } = await recoveryFixture(t);
  await fill(scopeLabel, JSON.stringify(scope));
  await button(reviewCatchUp).click();
  const held = Promise.withResolvers();
  await page.route(origin + recoveryPath, route => held.resolve(route), { times: 1 });
  await button(confirmCatchUp).click();
  const request = await held.promise;
  for (const name of [getChallenge, reviewReplacement, reviewCancellation, reviewCatchUp]) {
    assert.ok(await button(name).isDisabled());
  }
  await request.fulfill({ json: savedDirectory });
  const result = page.getByLabel(directoryLabel);
  await result.waitFor();
  await page.route(`${origin}/api/auth/revoke-sessions`, route => route.fulfill({ status: 401, json: {} }));
  page.once("dialog", dialog => dialog.accept());
  await button("Sign out of all sessions").click();
  await see(/within the last 10 minutes/);
  assert.ok(!await result.isVisible());
  assert.equal(await result.inputValue(), "");
  assert.equal(await page.getByLabel(scopeLabel).inputValue(), "");
  assert.ok(await button(reviewCatchUp).isDisabled());
});

test("local review, consent, one-use directory checks and explicit start after a cancellation", async t => {
  const { page, fill, see, button, posts, replies } = await recoveryFixture(t);
  const prior = { ...target, attempt: target.attempt - 1, wraps: endpoint };
  const row = { ...pending.row, attempt: prior.attempt, binding: ticket };
  const previous = {
    latest: { ...cancelled, row: { ...cancelled.row, attempt: prior.attempt, binding: ticket } },
    evidence: { ...evidence, request: prior, pending: { ...pending, row } },
  };
  await fill(replacementLabel, JSON.stringify(start, null, 2));
  await button(reviewReplacement).click();
  await see(/Start replacement · attempt 3 · paired device · 14-day wait/);
  await see(/other members’ names, public keys/);
  await see(target.device);
  assert.deepEqual(posts, []);
  assert.ok(!await button(startWait).isVisible());
  const next = { resume: crypto.randomUUID() };
  replies.push({ json: token }, { json: next }, { json: true }, { json: previous });
  await button(shareDirectory).click();
  await see(startWait);
  const checks = [advance, { ...advance, proof: token }, { ...advance, proof: next }, readAttempt];
  assert.deepEqual(posts, checks);
  replies.push({ json: pending }, { json: pendingStatus });
  await button(startWait).click();
  await see(/Attempt 3 is pending/);
  assert.deepEqual(posts, [...checks, { kind: "apply", ...scope, proof, operation: start.operation }, readAttempt]);
  assert.deepEqual(JSON.parse(await page.getByLabel(replacementStatus).inputValue()), pendingStatus);
  assert.equal(page.url(), recoveryPage);
  assert.deepEqual(await page.evaluate(() => [sessionStorage.length, localStorage.length]), [0, 0]);
});

test("a first root request needs a separate approval and edits retire consent", async t => {
  const { button, fill, posts, replies, see } = await recoveryFixture(t);
  const packet = packageFor({
    kind: "begin", request: { ...target, attempt: 1, root: endpoint },
    signatures: { ...evidence.begin, root: "14".repeat(64) },
  });
  await fill(replacementLabel, JSON.stringify(packet));
  await button(reviewReplacement).click();
  await see(/attempt 1 · original root device · 7-day wait/);
  replies.push({ json: true }, { json: { latest: null, evidence: null } });
  await button(shareDirectory).click();
  await see(startWait);
  await fill(replacementLabel, JSON.stringify(start));
  assert.ok(!await button(startWait).isVisible());
  assert.ok(!await button(shareDirectory).isVisible());
  assert.deepEqual(posts, [advance, readAttempt]);
});

test("final approval waits for eligibility, returns complete status and never repeats a recorded approval", async t => {
  const { page, fill, see, button, posts, replies } = await recoveryFixture(t);
  const result = page.getByLabel(replacementStatus);
  await page.clock.setFixedTime(new Date(started));
  await fill(replacementLabel, JSON.stringify(finish));
  await button(reviewReplacement).click();
  await see(/Final approval · attempt 3/);
  replies.push({ json: true }, { json: pendingStatus });
  await button(shareDirectory).click();
  await see(/Attempt 3 is pending/);
  assert.ok(!await button(approve).isVisible());
  await page.clock.setFixedTime(new Date(pending.row.eligible));
  await button(reviewReplacement).click();
  replies.push({ json: true }, { json: pendingStatus });
  await button(shareDirectory).click();
  await see(approve);
  assert.deepEqual(posts, [advance, readAttempt, advance, readAttempt]);
  replies.push({ json: finalized }, { json: finalStatus });
  await button(approve).click();
  await see(/service finalized attempt 3/);
  assert.deepEqual(posts.slice(4), [{ kind: "apply", ...scope, proof, operation: finish.operation }, readAttempt]);
  assert.deepEqual(JSON.parse(await result.inputValue()), finalStatus);
  await button(reviewReplacement).click();
  replies.push({ json: true }, { json: finalStatus });
  await button(shareDirectory).click();
  await result.waitFor();
  assert.deepEqual(posts.slice(6), [advance, readAttempt]);
  assert.ok(!await button(approve).isVisible());
  assert.deepEqual(JSON.parse(await result.inputValue()), finalStatus);
});

test("a sharing pause from a newer founder survives directory transfer verbatim", async t => {
  const { button, fill, see, posts, replies } = await recoveryFixture(t);
  const packet = structuredClone(start);
  packet.proof.directory.changes[0].action = { Control: {
    critical: true, effect: "hold", feature: "future rule", scope: "generalFeature",
    conversation: id(3), payload: [8, 25],
  } };
  await fill(replacementLabel, JSON.stringify(packet, null, 2));
  await button(reviewReplacement).click();
  replies.push({ json: true }, { json: pendingStatus });
  await button(shareDirectory).click();
  await see(/Attempt 3 is pending/);
  assert.deepEqual(posts, [{ ...advance, proof: packet.proof }, readAttempt]);
});

test("unknown, private, ambiguous and malformed proof fields are rejected before sharing", async t => {
  const { button, fill, see, posts } = await recoveryFixture(t);
  const raw = JSON.stringify(start);
  const { directory, pin } = proof;
  const change = item => ({ ...directory, changes: [item] });
  for (const value of [
    "1234-".repeat(13) + "1234", raw.replace('"wire":', '"wire":"secret","wire":'),
    { ...start, cursor: [genesis] }, { ...start, network: nextTicket },
    { ...start, operation: { ...start.operation, signatures: { ...evidence.begin, root: "23".repeat(64) } } },
    { ...start, operation: { ...start.operation, request: { ...target, root: nextTicket } } },
    ...[
      { resume: crypto.randomUUID() }, { pin: { ...pin, private: "secret" } }, { pin: { ...pin, genesis: id(0) } },
      { frontier: [endpoint] }, { frontier: [] }, { frontier: [id(55)] },
      { directory: { ...directory, routes: [] } }, { directory: { ...directory, genesis: [256] } },
      { directory: { ...directory, initial: { ...initial, devices: [{ ...device, seed: id(5) }] } } },
      { directory: change({ ...pairing, action: { Unknown: {} } }) },
      { directory: change({ ...pairing, action: { Invite: { device: id(1), proof: { ...initial, code: id(9) } } } }) },
      { directory: change({ ...pairing, action: { Account: { critical: true, effect: "add", feature: "é".repeat(33), payload: [] } } }) },
    ].map(fields => ({ ...start, proof: { ...proof, ...fields } })),
  ]) {
    await fill(replacementLabel, typeof value === "string" ? value : JSON.stringify(value));
    await button(reviewReplacement).click();
    await see(/Paste only the complete public replacement request/);
    assert.ok(!await button(shareDirectory).isVisible());
  }
  assert.deepEqual(posts, []);
});

test("stopping a directory check and replayed continuations never trigger an approval", async t => {
  const { page, button, fill, see, posts, replies } = await recoveryFixture(t);
  await fill(replacementLabel, JSON.stringify(start));
  await button(reviewReplacement).click();
  const held = Promise.withResolvers();
  await page.route(origin + recoveryPath, route => held.resolve(route), { times: 1 });
  await button(shareDirectory).click();
  const first = await held.promise;
  await see(/Checking directory · step 1/);
  await button("Stop checking the directory").click();
  await see(/Stopped checking.*No approval was sent/);
  await first.fulfill({ json: token });
  assert.ok(!await button(shareDirectory).isVisible());
  await button(reviewReplacement).click();
  replies.push({ json: token }, { json: token });
  await button(shareDirectory).click();
  await see(/Directory check incomplete/);
  assert.deepEqual(posts, [advance, { ...advance, proof: token }]);
  assert.ok(!await button(startWait).isVisible());
});

test("after a lost final approval reply, review retrieves the result without another apply", async t => {
  const { page, button, fill, see, posts, replies } = await recoveryFixture(t);
  await page.clock.setFixedTime(new Date(pending.row.eligible));
  await fill(replacementLabel, JSON.stringify(finish));
  await button(reviewReplacement).click();
  // The fixture drops the connection when the reply queue is empty.
  replies.push({ json: true }, { json: pendingStatus });
  await button(shareDirectory).click();
  await button(approve).click();
  await see(/Approval not confirmed.*review the same request/);
  assert.ok(!await button(approve).isVisible());
  assert.ok(!await page.getByLabel(replacementStatus).isVisible());
  replies.push({ json: true }, { json: finalStatus });
  await button(reviewReplacement).click();
  await button(shareDirectory).click();
  await see(/service finalized attempt 3/);
  assert.deepEqual(posts, [
    advance, readAttempt, { kind: "apply", ...scope, proof, operation: finish.operation }, advance, readAttempt,
  ]);
});

test("stale status requires review; a matching pending request needs no second apply", async t => {
  const { page, button, fill, see, posts, replies } = await recoveryFixture(t);
  await fill(replacementLabel, JSON.stringify(start));
  for (const json of [
    { latest: null, evidence: null }, { latest: cancelled, evidence },
    { ...pendingStatus, evidence: { ...evidence, begin: finalize } },
  ]) {
    await button(reviewReplacement).click();
    replies.push({ json: true }, { json });
    await button(shareDirectory).click();
    await see(/does not match the current attempt/);
    assert.ok(!await button(startWait).isVisible());
  }
  await button(reviewReplacement).click();
  replies.push({ json: true }, { json: pendingStatus });
  await button(shareDirectory).click();
  await see(/Attempt 3 is pending/);
  assert.deepEqual(JSON.parse(await page.getByLabel(replacementStatus).inputValue()), pendingStatus);
  assert.deepEqual(posts, Array(4).fill([advance, readAttempt]).flat());
});

test("disabled Google and mail options are hidden on both screens", async t => {
  const { page, info, see, button, submit } = await fixture(t);
  info.google = info.mail = false;
  info.user = user;
  await page.goto(`${origin}/account`);
  await see(user.name);
  assert.equal(await button("Link a Google account").isVisible(), false);
  assert.equal(await button("Add password sign-in").isVisible(), false);
  info.user = null;
  await submit("Sign out", "/api/auth/sign-out", {});
  await see("Sign in to Lalia");
  assert.equal(await button("Sign in with Google").isVisible(), false);
  assert.equal(await page.getByText("Forgot your password?").isVisible(), false);
});

test("no account controls when the account service is disabled", async t => {
  const { page, see } = await fixture(t);
  await page.route(`${origin}/account/info`, route =>
    route.fulfill({ status: 404, json: { message: "Accounts disabled" } }));
  await page.goto(`${origin}/account`);
  await see("Accounts disabled");
  assert.equal(await page.locator("button:visible, input:visible, summary:visible").count(), 0);
});

test("name, use and delete a passkey with a virtual localhost platform authenticator", async t => {
  const { page, info, options, see, submit, fill } = await fixture(t);
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  await cdp.send("WebAuthn.addVirtualAuthenticator", {
    options: {
      protocol: "ctap2", transport: "internal", hasResidentKey: true,
      hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
    },
  });
  const api = "/api/auth/passkey/";
  options.set(`${api}generate-register-options`, {
    rp: { name: "Local test", id: "localhost" }, challenge: "AQIDBA",
    user: { id: "BQYHCA", name: "member", displayName: user.name },
    pubKeyCredParams: [{ type: "public-key", alg: -7 }],
    authenticatorSelection: { residentKey: "required", userVerification: "required" },
  });
  options.set(`${api}generate-authenticate-options`, {
    rpId: "localhost", challenge: "CQoLDA", userVerification: "required",
  });
  info.user = user;
  await page.goto(`${origin}/account`);
  await see(user.name);
  const name = "Laptop <b>office</b>";
  await fill("Passkey name (optional)", name);
  info.passkeys = [{ id: "key", name }];
  const registration = await submit("Add a passkey", `${api}verify-registration`);
  assert.equal(registration.postDataJSON().name, name);
  const key = registration.postDataJSON().response;
  assert.ok(key.id && key.response.attestationObject);
  await see(/1 passkey/);
  await see(/Laptop <b>office<\/b>/);
  info.user = null;
  await submit("Sign out", "/api/auth/sign-out", {});
  await see("Sign in to Lalia");
  info.user = user;
  const authentication = await submit("Use a passkey", `${api}verify-authentication`);
  const assertion = authentication.postDataJSON().response;
  assert.equal(assertion.id, key.id);
  assert.ok(assertion.response.signature);
  await see(user.name);
  info.passkeys = [];
  let message;
  page.once("dialog", dialog => {
    message = dialog.message();
    return dialog.accept();
  });
  await submit("Delete passkey", `${api}delete-passkey`, { id: "key" });
  assert.match(message, /all other browser sessions/);
  await see("0 passkeys");
});
