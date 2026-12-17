// Only the outer Worker has browser cookies. Route every action for a
// genesis/account pair to the same object, even after a change of code.
import { json, readJson } from "./http.mjs";
import { isId } from "./proof.mjs";
import {
  AlreadyLinkedToDifferentDiscordError, authorizeNative, challengeRecovery, enrollRecovery, locateNative, redeemNative,
} from "./recovery-enrollment.mjs";

export function recoveryEnabled(env, ctx) {
  return isId(env.RECOVERY_SERVICE) && Boolean(env.RECOVERY_SIGNING_KEY && ctx.exports?.Recovery);
}

export function recoveryKey(env) {
  return crypto.subtle.importKey("pkcs8", Uint8Array.fromHex(env.RECOVERY_SIGNING_KEY),
    "Ed25519", false, ["sign"]);
}

const invalid = () => json(400, { error: "invalid_request" });
const denied = () => json(403, { error: "unavailable" });
const proofLimit = 11 * 1024 * 1024;
const issuer = "https://auth.wilk.dev";

function dispatch(env, ctx, body, login) {
  const { network, account } = body;
  if (!isId(network) || !isId(account)) return invalid();
  const target = ctx.exports.Recovery.getByName(`${env.PUBLIC_ORIGIN}:${network}:${account}`);
  const path = login ? "/internal/recovery" : "/recovery/device";
  return target.fetch(new Request(env.PUBLIC_ORIGIN + path, {
    method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify(login ? { body, login } : body),
  }));
}

// The caller has already checked same-origin POST and obtained a fresh
// Discord session directly from Better Auth. D1 checks it again on use.
export async function accountRecovery(request, env, ctx, { user, session }) {
  if (new URL(request.url).search) return invalid();
  const body = await readJson(request, proofLimit).catch(() => null);
  if (!body || typeof body !== "object" || Array.isArray(body)) return invalid();
  const login = {
    user: { id: user.id, discordId: user.discordId },
    session: { id: session.id, userId: session.userId },
  };
  const fields = Object.keys(body).length;
  const service = env.RECOVERY_SERVICE;
  if (body.kind === "native_code" && fields === 4 && env.PUBLIC_ORIGIN === issuer) {
    const reply = await authorizeNative(env.AUTH_DB, service, login, body);
    return reply ? json(200, reply) : denied();
  }
  if (body.kind === "challenge" && fields === 1) {
    const challenge = await challengeRecovery(env.AUTH_DB, service, await recoveryKey(env), login);
    return challenge ? json(200, challenge) : denied();
  }
  if (body.kind === "enroll" && fields === 2 && body.body) {
    try {
      const receipt = await enrollRecovery(env.AUTH_DB, service, await recoveryKey(env), login, body.body);
      return receipt ? json(200, receipt) : denied();
    } catch (error) {
      if (error instanceof AlreadyLinkedToDifferentDiscordError) {
        return json(409, { error: "already_linked_to_different_discord" });
      }
      throw error;
    }
  }
  const { kind, network, account, authority, membership, operation, proof } = body;
  const evidence = proof && typeof proof === "object" && !Array.isArray(proof);
  if (kind === "advance" && fields === 5 && isId(membership) && evidence
      || kind === "catch_up" && fields === 3
      || kind === "status" && fields === 4 && isId(authority)
      || kind === "apply" && fields === 5 && operation?.request?.network === network
        && operation?.request?.account === account && (
          (operation?.kind === "begin" || operation?.kind === "finalize") && evidence
          || operation?.kind === "cancel" && operation.by === "signed_in_device" && (evidence || proof === null)
        )) {
    return dispatch(env, ctx, body, login);
  }
  return invalid();
}

// Redeem directly for a device receipt. Browser cookies, caller-supplied
// session identifiers and general-purpose bearer tokens have no role here.
export async function nativeDevice(request, env, ctx) {
  const locate = request.url === issuer + "/native/directory";
  if (request.method !== "POST" || env.PUBLIC_ORIGIN !== issuer || (!locate && request.url !== issuer + "/native/device")
      || ["Origin", "Cookie", "Authorization"].some(name => request.headers.has(name))) return invalid();
  const body = await readJson(request, 64 * 1024).catch(() => null);
  if (locate) {
    if (!body || Object.keys(body).length !== 3) return invalid();
    const found = await locateNative(env.AUTH_DB, env.RECOVERY_SERVICE, body);
    if (!found) return denied();
    if (found.multiple) return json(409, { error: "multiple_networks" });
    const { network, account, login } = found;
    return dispatch(env, ctx, { kind: "native_directory", network, account }, login);
  }
  const { network, account } = body?.request ?? {};
  if (!isId(network) || !isId(account) || Object.keys(body).length !== 4) return invalid();
  const login = await redeemNative(env.AUTH_DB, env.RECOVERY_SERVICE, body);
  if (!login) return denied();
  return dispatch(env, ctx, { kind: "sign_in", network, account, request: body.request }, login);
}

export async function deviceRecovery(request, env, ctx) {
  const url = new URL(request.url);
  if (request.method !== "POST" || url.protocol !== "https:" || url.origin !== env.PUBLIC_ORIGIN
      || url.pathname !== "/recovery/device" || url.search
      || ["Origin", "Cookie", "Authorization"].some(name => request.headers.has(name))) return invalid();
  const body = await readJson(request, proofLimit).catch(() => null);
  return body ? dispatch(env, ctx, body) : invalid();
}
