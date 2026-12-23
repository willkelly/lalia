import { createAuth } from "./auth.mjs";
import { routeAccount } from "./account.mjs";
import { json } from "./http.mjs";
import { throttle } from "./limits.mjs";
import { deviceRecovery, nativeDevice, recoveryEnabled } from "./recovery-router.mjs";
import device, { relayAccess } from "./worker.mjs";
import html from "./account.html?raw";
import script from "./account-client.js?raw";
import rekey from "./rekey.mjs?raw";
import style from "./account.css?raw";

export { Registration } from "./worker.mjs";

const assets = new Map([
  // Opening a link is inert. Its fragment is read only by the account page.
  ["/register/open", ["text/html", html]],
  ["/account", ["text/html", html]],
  ["/account/native", ["text/html", html]],
  ["/account/reset", ["text/html", html]],
  ["/account/client.js", ["text/javascript", script]],
  ["/account/rekey.js", ["text/javascript", rekey]],
  ["/account/style.css", ["text/css", style]],
]);

function secure(response, immutable = false) {
  // Offer the source before sign-in and on the one-time code and error
  // pages. No script, ticket or session is needed to follow the link.
  const isHtml = response.headers.get("Content-Type")?.startsWith("text/html");
  if (__LALIA_SOURCE_URL__ && isHtml) {
    response = new HTMLRewriter().on("main", {
      element(main) {
        const link = `<a href="${__LALIA_SOURCE_URL__}" rel="noreferrer">Worker source code (AGPL-3.0-or-later)</a>`;
        const digest = `<small>SHA-256: <samp>${__LALIA_SOURCE_SHA256__}</samp></small>`;
        main.prepend(`<p>${link}<br>${digest}</p>`, { html: true });
      },
    }).transform(response);
  }
  const headers = new Headers(response.headers);
  const limitedPage = response.status === 429 && isHtml;
  headers.set("Cache-Control", immutable ? "public, max-age=31536000, immutable" : "no-store");
  headers.set("Referrer-Policy", limitedPage ? "no-referrer" : "strict-origin");
  headers.set("Strict-Transport-Security", "max-age=31536000");
  headers.set("X-Content-Type-Options", "nosniff");
  headers.set("Permissions-Policy", "camera=(), microphone=(), geolocation=(), payment=()");
  headers.set("Content-Security-Policy", limitedPage
    ? "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
    : `default-src 'none'; script-src 'self'${__LALIA_REKEY__ && isHtml ? " 'wasm-unsafe-eval'" : ""}; style-src 'self'; connect-src 'self'; ` +
      "frame-ancestors 'none'; base-uri 'none'; form-action 'self'");
  return new Response(response.body, { status: response.status, headers });
}

async function route(request, env, ctx) {
  const url = new URL(request.url);
  const path = url.pathname;
  if (url.protocol !== "https:" || url.origin !== env.PUBLIC_ORIGIN) {
    return json(403, { error: "wrong_origin" });
  }
  if (path === "/source" || path.startsWith("/source/")) {
    if (path !== __LALIA_SOURCE_URL__ || (request.method !== "GET" && request.method !== "HEAD")) {
      return json(404, { error: "not_found" });
    }
    // Fetch only the pinned path. Never forward cookies, query parameters,
    // ranges or conditional headers to the static asset service.
    const archive = await env.SOURCE.fetch(env.PUBLIC_ORIGIN + path, { method: request.method });
    if (archive.status !== 200) return json(503, { error: "unavailable" });
    return new Response(archive.body, { headers: {
      "Content-Type": "application/gzip",
      "Content-Disposition": `attachment; filename="${path.split("/").at(-1)}"`,
    } });
  }
  if (request.method === "GET" && path === "/account/rekey.wasm" && __LALIA_REKEY__ && recoveryEnabled(env, ctx)) {
    return new Response(Uint8Array.fromBase64(__LALIA_REKEY__), { headers: { "Content-Type": "application/wasm" } });
  }
  if (path === "/invite") {
    if (!recoveryEnabled(env, ctx) || !env.DISCORD_ADMISSION || url.search
        || !["GET", "HEAD"].includes(request.method)) return json(404, { error: "not_found" });
    // Link previews see the same static page, even for expired or spent
    // links. No login, provider redirect, script or invitation lookup.
    const page = `<!doctype html><html lang="en"><meta charset="utf-8">
      <meta name="viewport" content="width=device-width,initial-scale=1">
      <title>Lalia · Invitation</title><link rel="stylesheet" href="/account/style.css">
      <main><h1>Join a Lalia network</h1>
      <p>Copy this page’s address. In Lalia, choose <strong>Use invitation link</strong> and paste it there.</p>
      <p>Check the network and your Discord account before you confirm. Opening this page doesn’t use the invitation.</p></main>`;
    return new Response(request.method === "HEAD" ? null : page, { headers: { "Content-Type": "text/html; charset=utf-8" } });
  }
  if (request.method === "GET" && assets.has(path)) {
    if (path === "/account/native" && !recoveryEnabled(env, ctx)) return json(404, { error: "not_found" });
    const [type, source] = assets.get(path);
    return new Response(source, { headers: { "Content-Type": `${type}; charset=utf-8` } });
  }
  const limited = await throttle(request, env, ctx);
  if (limited) return limited;
  if (path === "/relay-auth") return relayAccess(request, env, ctx);
  if (path === "/recovery/device" && recoveryEnabled(env, ctx)) {
    return deviceRecovery(request, env, ctx);
  }
  if (["/native/device", "/native/directory", "/native/admit", "/native/enroll", "/native/invite"].includes(path) && recoveryEnabled(env, ctx)) {
    return nativeDevice(request, env, ctx);
  }
  if (path.startsWith("/account/") || path.startsWith("/api/auth/") || path === "/register/confirm") {
    return routeAccount(request, env, ctx, createAuth(env, env.AUTH_DB, fetch, ctx));
  }
  const result = await device.fetch(request, env, ctx);
  if (result.ok) {
    const { account_id } = await result.clone().json();
    if (account_id) {
      const active = await env.AUTH_DB.prepare(
        "SELECT id FROM user WHERE id = ? AND suspended = 0",
      ).bind(account_id).first();
      if (!active) return json(403, { error: "account_disabled" });
    }
  }
  return result;
}

export default {
  async fetch(request, env, ctx) {
    try {
      const result = await route(request, env, ctx);
      if (result.status >= 500) console.error("Lalia account service unavailable");
      if (result.status === 429) console.warn("Lalia account request limited");
      const archive = result.status === 200 && __LALIA_SOURCE_URL__ &&
        request.url === env.PUBLIC_ORIGIN + __LALIA_SOURCE_URL__;
      return secure(result, archive);
    } catch {
      console.error("Lalia account request failed");
      return secure(json(503, { error: "unavailable" }));
    }
  },
};
