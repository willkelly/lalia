import { isId, verify } from "./proof.mjs";

const headers = {
  "Cache-Control": "no-store",
  "Strict-Transport-Security": "max-age=31536000",
  "Permissions-Policy": "camera=(), microphone=(), geolocation=(), payment=(), usb=()",
  "Referrer-Policy": "no-referrer",
  "Content-Security-Policy": "default-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'",
  "X-Content-Type-Options": "nosniff",
};

function hex(bytes) {
  return Array.from(bytes, byte => byte.toString(16).padStart(2, "0")).join("");
}

function random() {
  return hex(crypto.getRandomValues(new Uint8Array(32)));
}

function randomCode() {
  // Reject the incomplete final range so every eight-digit string is equiprobable.
  const source = new Uint32Array(1);
  do crypto.getRandomValues(source); while (source[0] >= 4_200_000_000);
  return String(source[0] % 100_000_000).padStart(8, "0");
}

async function digest(attempt, code) {
  const data = new TextEncoder().encode(`lalia/registration/code\n${attempt}\n${code}\n`);
  return hex(new Uint8Array(await crypto.subtle.digest("SHA-256", data)));
}

function page(status, content) {
  return new Response(`<!doctype html><meta charset="utf-8"><title>Lalia</title>
    <main><h1>Lalia registration</h1>${content}</main>`, {
    status, headers: { ...headers, "Content-Type": "text/html; charset=utf-8" },
  });
}

function stale() {
  return page(410, "This step expired or was already used. Return to Lalia to check or retry.");
}

export function json(status, body) {
  return Response.json(body, { status, headers });
}

export function rateLimited(seconds, navigation = false) {
  const response = navigation
    ? page(429, `<p>Too many requests. Wait ${seconds} seconds, then
        <a href="/account" rel="noreferrer">return to your account</a> to try again.</p>
        <p>To add a device, reopen the device request from Lalia.</p>`)
    : json(429, { error: "rate_limited", message: "Too many requests. Try again later." });
  response.headers.set("Retry-After", String(seconds));
  return response;
}

// Limit even requests with no Content-Length header.
export async function readJson(request, limit = 1024) {
  if (request.headers.get("Content-Type")?.split(";")[0].trim() !== "application/json") return null;
  let result = "";
  let size = 0;
  if (!request.body) return null;
  const decoder = new TextDecoder();
  for await (const chunk of request.body) {
    size += chunk.length;
    if (size > limit) return null;
    result += decoder.decode(chunk, { stream: true });
  }
  return JSON.parse(result + decoder.decode());
}

async function device(body, kind, env, registry, now) {
  const origin = env.PUBLIC_ORIGIN;
  const error = await verify(body, kind, origin, now());
  if (error) return json(error === "invalid_request" ? 400 : 401, { error });
  const hash = kind === "finish" ? await digest(body.attempt, body.code) : null;
  const event = {
    kind, attempt: body.attempt, endpoint: body.endpoint, now: now(),
    ticket: kind === "begin" ? random() : null, digest: hash,
  };
  // Check the exact pending owner before permitting the final write. A
  // different confirmation may have arrived during the D1 read.
  if (kind === "finish") {
    const pending = registry.lookupCode(event);
    if (pending) {
      const active = await env.AUTH_DB.prepare(
        "SELECT id FROM user WHERE id = ? AND suspended = 0",
      ).bind(pending.account_id).first();
      event.now = now();
      if (!active) {
        registry.cancelCode(pending.account_id, body.endpoint, pending.confirmation, event.now);
        return json(403, { error: "account_disabled" });
      }
      const current = registry.lookupCode(event);
      if (current && current.confirmation !== pending.confirmation) return json(409, { error: "code_unavailable" });
    }
  }
  const result = registry.device(event);
  if (kind === "begin") await registry.schedule();
  if (result.error === "overloaded") return json(503, result);
  if (result.error) return json(result.error === "unknown_attempt" ? 404 : 409, result);
  if (!result.ticket) return json(200, result);
  return json(200, {
    status: result.status, browser_url: `${origin}/register/open#ticket=${result.ticket}`,
  });
}

// The calling entrypoint authenticates the Lalia account and obtains consent.
async function internal(body, path, registry, now, db) {
  const { ticket, account_id, endpoint } = body;
  const fields = Object.keys(body).length;
  const invalid = () => json(400, { error: "invalid_request" });
  if (path === "/internal/relay") {
    if (fields !== 1 || !isId(endpoint)) return invalid();
    const allowed = await registry.relayAllowed(endpoint, id => db.prepare(
      "SELECT id FROM user WHERE id = ? AND suspended = 0",
    ).bind(id).first());
    return json(allowed ? 200 : 403, allowed);
  }
  const lookup = path === "/internal/lookup";
  if (!lookup && (typeof account_id !== "string" || !/^[a-zA-Z0-9_-]{1,128}$/.test(account_id))) {
    return invalid();
  }
  if (path === "/internal/endpoints") {
    if (fields !== 1) return invalid();
    const pending = registry.pending(account_id, now());
    return json(200, { endpoints: registry.endpoints(account_id), pending });
  }
  if (path === "/internal/cancel") {
    if (fields !== 3 || !isId(endpoint) || !isId(body.confirmation)) return invalid();
    return registry.cancelCode(account_id, endpoint, body.confirmation, now())
      ? json(200, { cancelled: true }) : json(404, { error: "unknown_confirmation" });
  }
  if (path === "/internal/cancel-account") {
    if (fields !== 1) return invalid();
    registry.cancelAccount(account_id);
    return json(200, { cancelled: true });
  }
  if (path === "/internal/remove") {
    if (fields !== 2 || !isId(endpoint)) return invalid();
    return registry.remove(account_id, endpoint)
      ? json(200, { removed: true }) : json(404, { error: "unknown_endpoint" });
  }
  if (!isId(ticket) || fields !== (lookup ? 1 : 3)) return invalid();
  if (!lookup && (typeof body.session_id !== "string" || !/^[a-zA-Z0-9_-]{1,128}$/.test(body.session_id))) return invalid();
  const row = registry.lookup(ticket, now());
  if (lookup) return row ? json(200, { endpoint: row.endpoint }) : json(410, { error: "invalid_ticket" });
  if (!row) return stale();
  const code = randomCode();
  const hash = await digest(row.attempt, code);
  // A sign-out could have committed since the account router read the
  // session. Check ownership again here, and invalidate the in-flight
  // check if a cancellation crosses this D1 read.
  const error = await registry.issue(account_id, () => db.prepare(`
    SELECT u.id FROM user u JOIN session s ON s.userId = u.id
    WHERE u.id = ? AND s.id = ? AND u.suspended = 0 AND u.discordId IS NOT NULL
      AND julianday(s.expiresAt) > julianday('now')
      AND julianday(s.createdAt) > julianday('now', '-10 minutes')
      AND julianday(s.createdAt) <= julianday('now')
  `).bind(account_id, body.session_id).first(), () => ({
    kind: "confirm", ticket, account_id, digest: hash, confirmation: random(), now: now(),
  }));
  if (error === "sign_in_again") return json(401, { error });
  if (error === "invalid_ticket") return stale();
  if (error === "code_active") {
    return page(409, `A code is already active. Use the original code or wait for it to expire.
      <a href="/account">Manage pending codes</a>.`);
  }
  await registry.schedule();
  return page(200, `
    <p>Lalia account: <b>${account_id}</b></p>
    <p>Device: <b>${row.endpoint.slice(0, 8)}…${row.endpoint.slice(-8)}</b></p>
    <p>Enter this code only in your own Lalia app to finish linking your account.</p>
    <p><code>${code}</code></p>
    <p>Never share this code with anyone. It expires in at most two minutes.</p>
    <p><a href="/account">Manage pending codes</a></p>`);
}

const devicePaths = new Set(["/register/begin", "/register/status", "/register/finish"]);
const privatePaths = new Set([
  "/internal/lookup", "/internal/confirm", "/internal/endpoints", "/internal/remove",
  "/internal/cancel", "/internal/cancel-account", "/internal/limit", "/internal/relay",
]);

export function rejectDeviceRequest(request, env) {
  const { origin, protocol, pathname } = new URL(request.url);
  if (protocol !== "https:" || origin !== env.PUBLIC_ORIGIN) return json(403, { error: "wrong_origin" });
  if (request.method !== "POST" || !devicePaths.has(pathname)) return json(404, { error: "not_found" });
  const from = request.headers.get("Origin");
  if (from != null && from !== origin) return json(403, { error: "wrong_origin" });
  return null;
}

// Only Registration.fetch dispatches private requests here. The public Worker
// checks the device allowlist before obtaining a Durable Object stub.
export async function handle(request, env, registry, now = Date.now) {
  const { pathname } = new URL(request.url);
  const privatePost = request.method === "POST" && privatePaths.has(pathname);
  if (!privatePost) {
    const rejection = rejectDeviceRequest(request, env);
    if (rejection) return rejection;
  }
  const body = await readJson(request).catch(() => null);
  if (!body) return json(400, { error: "invalid_request" });
  if (pathname === "/internal/limit") {
    // Short: origin, network(s), optional pair and identity. Daily:
    // username and matching network(s). Older Workers also send an origin
    // key, with or without per-network daily keys.
    if (!Array.isArray(body)) return json(400, { error: "invalid_request" });
    const split = body.findIndex(b => b?.seconds === 86400);
    const short = split < 0 ? body : body.slice(0, split);
    const daily = body.slice(short.length);
    const matching = !daily.length || (short.length === 4 && [2, 3].includes(daily.length))
      || (short.length === 5 && [3, 4].includes(daily.length));
    if (short.length < 2 || short.length > 5 || !matching
        || !body.every(b => isId(b?.key) && Number.isSafeInteger(b.count) && b.count > 0)
        || !short.every(b => Number.isSafeInteger(b.seconds) && b.seconds > 0 && b.seconds <= 900
          && b.seconds === short[0].seconds)
        || !daily.every(b => b.seconds === 86400)
        || new Set(body.map(b => b.key)).size !== body.length) {
      return json(400, { error: "invalid_request" });
    }
    const retry = registry.charge(short, daily, now());
    await registry.schedule();
    return retry ? rateLimited(retry) : new Response(null, { status: 204 });
  }
  if (privatePost) return internal(body, pathname, registry, now, env.AUTH_DB);
  return device(body, pathname.slice("/register/".length), env, registry, now);
}
