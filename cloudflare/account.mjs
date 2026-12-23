import { isId } from "./proof.mjs";
import { json, readJson } from "./http.mjs";
import { savePassword } from "./enroll.mjs";
import { freshMember } from "./auth.mjs";
import { accountLookups, oauthCallbacks, throttleMember } from "./limits.mjs";
import { cancelAccountCodes, registry } from "./registry-client.mjs";
import { accountRecovery, recoveryEnabled } from "./recovery-router.mjs";

// Expose only the browser actions in the account UI. In particular there
// is no password signup, implicit provider linking, or direct profile API.
const publicActions = new Set([
  "POST /api/auth/sign-in/social", "POST /api/auth/sign-in/username", "POST /api/auth/sign-out",
  ...oauthCallbacks,
  "POST /api/auth/request-password-reset", "POST /api/auth/reset-password",
  "GET /api/auth/passkey/generate-authenticate-options", "POST /api/auth/passkey/verify-authentication",
]);
const freshActions = new Set([
  "POST /api/auth/link-social", "GET /api/auth/passkey/generate-register-options",
  "POST /api/auth/passkey/verify-registration",
]);
const accountActions = new Set([
  ...accountLookups, "POST /register/confirm", "POST /api/auth/revoke-sessions", "POST /api/auth/passkey/delete-passkey",
]);
const unavailable = () => json(404, { message: "Unknown account action." });
const signIn = () => json(401, { message: "Please sign out and sign in again to continue." });

async function accountInfo(env, ctx, auth, headers, session, fresh, ticket) {
  const settings = {
    google: Boolean(env.GOOGLE_CLIENT_ID && env.GOOGLE_CLIENT_SECRET),
    mail: Boolean(env.EMAIL && env.RESET_FROM),
  };
  if (recoveryEnabled(env, ctx)) {
    settings.recoveryService = env.RECOVERY_SERVICE;
    settings.recoveryFresh = fresh && session.session.discordSignIn === true;
    if (settings.recoveryFresh && env.DISCORD_ADMISSION) settings.inviteNetwork = env.DISCORD_ADMISSION.split(":")[0];
  }
  const user = session?.user;
  if (!user) return json(200, settings);
  const [accounts, keys] = await Promise.all([
    auth.api.listUserAccounts({ headers }),
    auth.api.listPasskeys({ headers }),
  ]);
  let endpoint;
  if (isId(ticket)) {
    const response = await registry(ctx, env.PUBLIC_ORIGIN, "lookup", { ticket });
    if (response.ok) endpoint = (await response.json()).endpoint;
  }
  return json(200, {
    ...settings, endpoint, fresh,
    canReplacePassword: Boolean(fresh && session.session.discordSignIn && user.emailVerified
      && !user.recoveryBlocked && user.username && accounts.some(a => a.providerId === "credential")),
    user: {
      discordId: user.discordId, name: user.name, username: user.username,
      email: user.emailVerified && !user.recoveryBlocked ? user.email : undefined,
      recoveryBlocked: user.recoveryBlocked,
    },
    providers: accounts.map(a => a.providerId),
    googleAccounts: accounts.filter(a => a.providerId === "google")
      .map(({ id, accountId, createdAt }) => ({ id, accountId, createdAt })),
    passkeys: keys.map(({ id, name, createdAt }) => ({ id, name, createdAt })),
  });
}

async function unlinkGoogle(request, auth) {
  const { headers } = request;
  const { id } = await request.json().catch(() => null) ?? {};
  if (typeof id !== "string" || !id) return unavailable();
  // unlinkAccount takes the Better Auth row ID, not Google's subject ID.
  const accounts = await auth.api.listUserAccounts({ headers });
  if (!accounts.some(a => a.providerId === "google" && a.id === id)) return unavailable();
  return auth.api.unlinkAccount({ headers, body: { accountId: id }, asResponse: true });
}

// Browser descriptions are hints, not verified device identities. Never send
// raw user agents, addresses or session tokens to the account page.
function browser(agent) {
  const name = /Edg(?:e|A|iOS)?\//.test(agent) ? "Edge"
    : /(?:Firefox|FxiOS)\//.test(agent) ? "Firefox"
    : /(?:Chrome|CriOS)\//.test(agent) ? "Chrome"
    : /Safari\//.test(agent) ? "Safari" : "Browser";
  const platform = /iPhone|iPad|Android|Windows|Macintosh|Linux/.exec(agent)?.[0];
  return platform ? `${name} on ${platform}` : name;
}

async function sessions(auth, { user, session }) {
  const { adapter } = await auth.$context;
  const limit = 100;
  const rows = await adapter.findMany({
    model: "session", select: ["id", "createdAt", "userAgent"],
    where: [
      { field: "userId", value: user.id },
      { field: "expiresAt", operator: "gt", value: new Date() },
    ],
    sortBy: { field: "createdAt", direction: "desc" },
    limit: limit + 1,
  });
  return json(200, {
    hasMore: rows.length > limit,
    sessions: rows.slice(0, limit).map(({ id, createdAt, userAgent }) => ({
      id, createdAt, current: id === session.id, browser: browser(userAgent),
    })),
  });
}

// One owner-scoped delete, including when the account has more sessions
// than Better Auth's list-based revokeOtherSessions would see.
async function revokeOthers(auth, { user, session }, target = []) {
  const { adapter } = await auth.$context;
  return adapter.deleteMany({
    model: "session", where: [
      { field: "userId", value: user.id },
      { field: "id", operator: "ne", value: session.id },
      ...target,
    ],
  });
}

async function revokeSession(request, auth, session) {
  const { id } = await request.json().catch(() => null) ?? {};
  if (typeof id !== "string" || !id) return unavailable();
  const removed = await revokeOthers(auth, session, [
    { field: "id", value: id },
    { field: "expiresAt", operator: "gt", value: new Date() },
  ]);
  return removed === 1 ? json(200, { removed: true }) : unavailable();
}

async function changeSignIn(ctx, origin, auth, session, response) {
  if (!response.ok) return response;
  let warning;
  try {
    await revokeOthers(auth, session);
  } catch {
    // Still retire codes if the separate D1 delete failed.
    warning = "Sign-in changed, but other sessions may still be active. Sign out of all sessions below.";
  }
  const failure = await cancelAccountCodes(ctx, origin, session.user, warning ?? "Sign-in changed.");
  if (warning) return json(409, { committed: true, error: "sessions_not_revoked", message: failure?.message ?? warning });
  return failure ? json(409, failure) : response;
}

async function endSessions(ctx, origin, user, response, change) {
  if (!response.ok) return response;
  const failure = await cancelAccountCodes(ctx, origin, user, change);
  if (!failure) return response;
  const result = json(409, failure);
  // Even a partial failure must clear the browser cookie on sign-out all.
  for (const cookie of response.headers.getSetCookie()) result.headers.append("Set-Cookie", cookie);
  return result;
}

async function endpoints(ctx, origin, user) {
  const response = await registry(ctx, origin, "endpoints", { account_id: user.id });
  const { endpoints: list, pending = [] } = response.ok ? await response.json() : {};
  if (!Array.isArray(list) || !list.every(isId) || !Array.isArray(pending)
      || !pending.every(p => isId(p?.endpoint) && isId(p.confirmation) && Number.isSafeInteger(p.deadline))) {
    return json(503, { message: "Could not load endpoints. Reload to try again." });
  }
  return json(200, { endpoints: list, pending: pending.map(({ endpoint, confirmation, deadline }) =>
    ({ endpoint, confirmation, deadline })) });
}

async function cancelCode(request, ctx, origin, user) {
  const { endpoint, confirmation } = await readJson(request).catch(() => null) ?? {};
  if (!isId(endpoint) || !isId(confirmation)) return json(400, { message: "Select a pending code." });
  const response = await registry(ctx, origin, "cancel", { account_id: user.id, endpoint, confirmation });
  if (!response.ok || (await response.json()).cancelled !== true) {
    return json(response.status >= 500 ? 503 : 409,
      { message: "Could not cancel this code. Reload to check your devices." });
  }
  return json(200, { cancelled: true });
}

async function removeEndpoint(request, ctx, origin, user) {
  const { endpoint } = await request.json().catch(() => null) ?? {};
  if (!isId(endpoint)) return json(400, { message: "Select a registered endpoint." });
  const response = await registry(ctx, origin, "remove", { account_id: user.id, endpoint });
  if (!response.ok || (await response.json()).removed !== true) {
    return json(response.status >= 500 ? 503 : 409,
      { message: "Could not remove this endpoint. Reload to check your devices." });
  }
  return json(200, { removed: true });
}

function confirmationError(status, message, ticket) {
  return new Response(`<!doctype html><meta charset="utf-8"><title>Lalia · Account</title>
    <meta name="viewport" content="width=device-width,initial-scale=1">
    <link rel="stylesheet" href="/account/style.css">
    <main><h1>Device confirmation</h1><p>${message}</p>
    <a href="/account${ticket ? `#ticket=${ticket}` : ""}">Return to your account</a></main>`, {
    status, headers: { "Content-Type": "text/html; charset=utf-8", "Cache-Control": "no-store" },
  });
}

// The device form navigates directly to the one-time code. If the session
// expires between loading the page and submitting, keep the ticket for retry.
async function confirm(request, ctx, origin, session, fresh) {
  const values = (await request.formData().catch(() => null))?.getAll("ticket");
  if (values?.length !== 1 || !isId(values[0])) {
    return confirmationError(400, "Invalid device request. Return to Lalia and try again.");
  }
  const [ticket] = values;
  if (!fresh) return confirmationError(401, "Sign in again, then compare the endpoint and request a code.", ticket);
  const response = await registry(ctx, origin, "confirm", {
    ticket, account_id: session.user.id, session_id: session.session.id,
  }).catch(() => null);
  if (response?.status === 401) return confirmationError(401, "Sign in again, then compare the endpoint and request a code.", ticket);
  if (response?.ok || response?.status === 409 || response?.status === 410) return response;
  return confirmationError(503, "Could not get a code. Check the device status in Lalia before retrying.", ticket);
}

export async function routeAccount(request, env, ctx, auth) {
  const { headers, method } = request;
  const { pathname, origin } = new URL(request.url);
  const from = headers.get("Origin");
  if (origin !== env.PUBLIC_ORIGIN || ((method === "POST" || from !== null) && from !== origin)) {
    return json(403, { error: "wrong_origin" });
  }
  const action = `${method} ${pathname}`;
  const recovery = action === "POST /account/recovery";
  if (recovery && (!recoveryEnabled(env, ctx) || !origin.startsWith("https:"))) return unavailable();
  if (action === "POST /api/auth/sign-in/social" || action === "POST /api/auth/link-social") {
    const { provider, idToken } = await request.clone().json().catch(() => null) ?? {};
    if (idToken !== undefined || (provider !== "google" && !(provider === "discord" && pathname === "/api/auth/sign-in/social"))) {
      return unavailable();
    }
  }
  if (publicActions.has(action)) return auth.handler(request);
  if (!freshActions.has(action) && !accountActions.has(action)) return unavailable();
  const session = await auth.api.getSession({ headers, query: { disableCookieCache: true } });
  const user = session?.user;
  const admitted = typeof user?.discordId === "string" && /^[1-9][0-9]{0,19}$/.test(user.discordId) && !user.suspended;
  const fresh = freshMember(session);
  if (action === "POST /register/confirm") return confirm(request, ctx, origin, session, fresh);
  if (user && !admitted) return signIn();
  if (pathname === "/account/info") {
    const ticket = method === "POST" ? (await readJson(request).catch(() => null))?.ticket : null;
    if (method === "POST" && !isId(ticket)) return json(400, { error: "invalid_request" });
    return accountInfo(env, ctx, auth, headers, session, fresh, ticket);
  }
  if (user && action === "GET /account/endpoints") return endpoints(ctx, origin, user);
  const listing = action === "GET /account/sessions";
  if (!user || (!listing && !fresh)) return signIn();
  if (recovery && session.session.discordSignIn !== true) return signIn();
  const limited = await throttleMember(request, env, ctx);
  if (limited) return limited;
  if (recovery) return accountRecovery(request, env, ctx, session);
  if (listing) return sessions(auth, session);
  if (freshActions.has(action)) return auth.handler(request);
  if (action === "POST /account/cancel-code") return cancelCode(request, ctx, origin, user);
  if (action === "POST /account/password") return savePassword(request, env, ctx, auth, session);
  if (action === "POST /account/remove-endpoint") return removeEndpoint(request, ctx, origin, user);

  if (action === "POST /account/revoke-session") {
    return endSessions(ctx, origin, user, await revokeSession(request, auth, session), "Session signed out.");
  }
  if (action === "POST /api/auth/revoke-sessions") {
    return endSessions(ctx, origin, user, await auth.handler(request), "All sessions signed out.");
  }
  if (action === "POST /account/unlink-google") {
    return changeSignIn(ctx, origin, auth, session, await unlinkGoogle(request, auth));
  }
  if (action === "POST /api/auth/passkey/delete-passkey") {
    return changeSignIn(ctx, origin, auth, session, await auth.handler(request));
  }
  return unavailable();
}
