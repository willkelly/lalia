import { json, rateLimited, readJson } from "./http.mjs";

// Keep the cross-site navigation exception identical to the router's allowlist.
export const oauthCallbacks = ["GET /api/auth/callback/discord", "GET /api/auth/callback/google"];

// Only these account routes reach getSession, including before a mutation.
export const accountLookups = new Set([
  "GET /account/info", "POST /account/info", "GET /account/endpoints", "POST /account/password",
  "POST /account/cancel-code", "POST /account/remove-endpoint", "POST /account/unlink-google",
  "GET /account/sessions", "POST /account/revoke-session", "POST /account/recovery",
]);

// Per address (IPv6 /64), window in seconds, per action across the origin,
// then optional identity field, per address + identity, per identity.
const publicPolicies = new Map([
  ["POST /register/begin", [20, 600, 40960]],
  ["POST /register/status", [120, 60, 163840]],
  ["POST /register/finish", [30, 60, 40960]],
  ["POST /api/auth/sign-in/username", [30, 300, 40960, "username", 8, 32]],
  ["POST /api/auth/request-password-reset", [15, 900, 10240, "email", 3, 12]],
  ["POST /api/auth/reset-password", [15, 300, 10240]],
  ["POST /api/auth/sign-in/social", [30, 60, 40960]],
  ["GET /api/auth/passkey/generate-authenticate-options", [30, 60, 40960]],
  ["POST /api/auth/passkey/verify-authentication", [30, 60, 40960]],
]);

// Charged by the account router only after it authorizes the action.
const memberPolicies = new Map([
  ["GET /account/sessions", [30, 60, 40960]],
  ["POST /account/recovery", [120, 60, 40960]],
  ["POST /account/password", [10, 300, 10240]],
  ["POST /api/auth/link-social", [10, 60, 10240]],
  ["GET /api/auth/passkey/generate-register-options", [15, 60, 10240]],
  ["POST /api/auth/passkey/verify-registration", [15, 60, 10240]],
]);

// Group IPv4-mapped addresses with IPv4. Never trust client forwarding headers.
function connectingIP(request) {
  const ip = request.headers.get("CF-Connecting-IP");
  if (!ip || ip.length > 45 || !/^[\da-f:.]+$/i.test(ip)) return "unknown";
  if (!ip.includes(":")) {
    const octets = ip.split(".");
    return octets.length === 4 && octets.every(n => /^\d{1,3}$/.test(n) && +n <= 255 && String(+n) === n)
      ? ip : "unknown";
  }
  const url = URL.parse(`https://[${ip}]`);
  if (!url) return "unknown";
  const address = url.hostname.slice(1, -1);
  if (/^::ffff:[\da-f]+:[\da-f]+$/.test(address)) {
    return address.slice(7).split(":").flatMap(hex => {
      const word = parseInt(hex, 16);
      return [word >> 8, word & 255];
    }).join(".");
  }
  return address;
}

// Expand :: (which can span either prefix) before taking the /64.
function network(address) {
  if (!address.includes(":")) return address;
  const [left, right] = address.split("::");
  const head = left ? left.split(":") : [];
  const tail = right ? right.split(":") : [];
  return [...head, ...Array(8 - head.length - tail.length).fill("0"), ...tail].slice(0, 4).join(":");
}

// Same-origin GETs often omit Origin. Require affirmative browser context
// and reject contradictory headers before charging browser requests.
function sameOrigin(headers, origin) {
  const from = headers.get("Origin");
  const site = headers.get("Sec-Fetch-Site");
  const referrer = headers.get("Referer");
  return (from !== null || site !== null || referrer !== null)
    && (from === null || from === origin)
    && (site === null || site === "same-origin")
    && (referrer === null || URL.parse(referrer)?.origin === origin);
}

// Check before reading a body, looking up a session or charging the registry.
async function burst(request, env, { pathname, origin }) {
  const action = `${request.method} ${pathname}`;
  let group;
  if (pathname.startsWith("/api/auth/")) group = "auth";
  else if (action === "POST /recovery/device" || action === "POST /native/device"
    || action === "POST /native/directory" || action === "POST /native/admit"
    || action === "POST /native/enroll" || action === "POST /native/invite") group = "recovery";
  else if (accountLookups.has(action)) group = "account";
  else if (action === "POST /register/confirm") group = "confirm";
  else return;

  const from = request.headers.get("Origin");
  const site = request.headers.get("Sec-Fetch-Site");
  const navigate = request.headers.get("Sec-Fetch-Mode") === "navigate";
  const callback = navigate && request.headers.get("Sec-Fetch-Dest") === "document" && oauthCallbacks.includes(action);
  if ((from !== null && from !== origin) || site === "same-site" || (site === "cross-site" && !callback)) {
    return json(403, { error: "wrong_origin" });
  }
  const key = `lalia-registration:${group}:${network(connectingIP(request))}`;
  const { success } = await env.AUTH_BURST.limit({ key });
  if (!success) return rateLimited(10, callback || (navigate && group === "confirm"));
}

export async function throttle(request, env, ctx) {
  const url = new URL(request.url);
  return await burst(request, env, url) ?? limit(request, env, ctx, publicPolicies, url);
}

export function throttleMember(request, env, ctx) {
  return limit(request, env, ctx, memberPolicies, new URL(request.url));
}

async function limit(request, env, ctx, policies, { pathname, origin }) {
  const action = `${request.method} ${pathname}`;
  const policy = policies.get(action);
  if (!policy) return;
  if (typeof env.BETTER_AUTH_SECRET !== "string" || env.BETTER_AUTH_SECRET.length < 32) {
    return json(503, { error: "unavailable" });
  }
  const from = request.headers.get("Origin");
  if (request.method === "GET" ? !sameOrigin(request.headers, origin)
    : from !== origin && (from !== null || !pathname.startsWith("/register/"))) {
    return json(403, { error: "wrong_origin" });
  }
  const [max, seconds, total, field, pairMax, targetMax] = policy;
  let identity;
  if (field) {
    const body = await readJson(request.clone(), 4096).catch(() => null);
    if (typeof body?.[field] !== "string" || body[field].length > 320) {
      return json(400, { error: "invalid_request" });
    }
    identity = body[field].trim().toLowerCase();
  }
  const encoder = new TextEncoder();
  const secret = await crypto.subtle.importKey("raw", encoder.encode(env.BETTER_AUTH_SECRET),
    { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  async function bucket(kind, value, count, window = seconds, scope) {
    const data = encoder.encode(JSON.stringify(["lalia/limits", action, kind, value]));
    const bytes = new Uint8Array(await crypto.subtle.sign("HMAC", secret, data));
    return { key: Array.from(bytes, b => b.toString(16).padStart(2, "0")).join(""), count, seconds: window, scope };
  }
  const ip = network(connectingIP(request));
  const prefix = ip.includes(":") ? ip.slice(0, ip.lastIndexOf(":")) : null;
  const buckets = [bucket("action", null, total)];
  function addNetworks(kind, count, window) {
    buckets.push(bucket(kind, ip, count, window));
    if (prefix) buckets.push(bucket(kind, prefix, count * 8, window));
  }
  addNetworks("ip", max, seconds);
  // The shared identity limit is already tighter than eight pair limits.
  if (field) buckets.push(bucket("pair", [ip, identity], pairMax), bucket(field, identity, targetMax));
  if (field === "username") {
    // Keep the origin-wide backstop short. A busy network or a flood of
    // arbitrary usernames must not disable password login for a whole day.
    // Distinguish this layout from older Workers' leading daily origin key.
    buckets.push(bucket("daily-username", identity, 100, 86400, "username"));
    addNetworks("daily-ip", 300, 86400);
  }
  const result = await ctx.exports.Registration.getByName(origin).fetch(`${origin}/internal/limit`, {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(await Promise.all(buckets)),
  });
  if (result.status !== 204) return result;
}
