// Only the outer Worker has browser cookies. Route every action for a
// genesis/account pair to the same object, even after a change of code.
import { json, readJson } from "./http.mjs";
import { isId } from "./proof.mjs";
import {
  AlreadyLinkedToDifferentDiscordError, authorizeNative, challengeRecovery, enrollRecovery, invitationDigest,
  linkedAccounts, locateNative, redeemNative,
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
  if (body.kind === "linked_accounts" && fields === 2 && typeof body.after === "string") {
    const page = await linkedAccounts(env.AUTH_DB, service, login, body.after, true);
    return page ? json(200, page) : denied();
  }
  if (body.kind === "native_code" && env.PUBLIC_ORIGIN === issuer) {
    const consent = body.invitation ?? body.service;
    if (consent !== undefined) {
      if (fields !== 5 || !isId(consent?.network) || consent.network !== env.DISCORD_ADMISSION?.split(":")[0]
          || consent.discordId !== user.discordId || Object.keys(consent).length !== 3
          || (body.service !== undefined ? !validService(consent.service_account) : !isId(consent.digest))) return invalid();
    } else if (fields !== 4) return invalid();
    const reply = await authorizeNative(env.AUTH_DB, service, login, body, consent);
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
      || kind === "devices" && fields === 3
      || kind === "placement" && fields === 4 && body.request?.network === network
        && body.request?.account === account && Object.keys(body.request).length === 4
        && isId(body.request.tip) && Array.isArray(body.request.devices)
        && body.request.devices.length <= 64 && body.request.devices.every(isId)
      || kind === "revoke_device" && fields === 4 && body.request?.network === network
        && body.request?.account === account && Object.keys(body.request).length === 7
        && ["tip", "device", "public"].every(key => isId(body.request[key]))
        && typeof body.request.wraps === "string" && typeof body.request.recovery === "string"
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

const validService = selection => selection === "new" || isId(selection);

// Redeem directly for one signed operation. Browser cookies, caller-supplied
// session identifiers and general-purpose bearer tokens have no role here.
export async function nativeDevice(request, env, ctx) {
  const locate = request.url === issuer + "/native/directory";
  const admit = request.url === issuer + "/native/admit" && Boolean(env.DISCORD_ADMISSION);
  const enroll = request.url === issuer + "/native/enroll" && Boolean(env.DISCORD_ADMISSION);
  const register = request.url === issuer + "/native/invite" && Boolean(env.DISCORD_ADMISSION);
  const [genesis, founder] = env.DISCORD_ADMISSION?.split(":") ?? [];
  if (request.method !== "POST" || env.PUBLIC_ORIGIN !== issuer || (!locate && !admit && !enroll && !register && request.url !== issuer + "/native/device")
      || ["Origin", "Cookie", "Authorization"].some(name => request.headers.has(name))) return invalid();
  const body = await readJson(request, 64 * 1024).catch(() => null);
  if (!body || typeof body !== "object" || Array.isArray(body)) return invalid();
  const selection = body.service_account;
  let consent;
  if (Object.hasOwn(body, "invite")) {
    if (!isId(genesis) || selection !== undefined || (!locate && !admit && !enroll)) return invalid();
    const digest = await invitationDigest(body.invite);
    if (!digest) return invalid();
    consent = { network: genesis, digest };
  } else if (selection !== undefined) {
    if (!isId(genesis) || !validService(selection) || register || admit || body.refresh !== undefined) return invalid();
    if (selection === "new") {
      if (!enroll && !(locate && body.signup === true)) return invalid();
    } else {
      if (enroll || body.signup !== undefined) return invalid();
      if (!locate && (body.request?.account !== selection || body.request.network !== genesis)) return invalid();
    }
    consent = { network: genesis, service_account: selection };
  }
  const fields = Object.keys(body).length - Number(!!consent);
  const route = { network: genesis, account: founder, digest: consent?.digest };
  const validAdmission = packet => packet?.network === genesis && isId(packet.account)
    && (!!route.digest || packet.account === founder) && isId(packet.tip)
    && packet.guest && Object.keys(packet).length === 4;
  if (register) {
    if (fields !== 4 || body.request?.network !== genesis || !isId(body.request.account)) return invalid();
    const login = await redeemNative(env.AUTH_DB, env.RECOVERY_SERVICE, body);
    return login ? dispatch(env, ctx, { kind: "native_invite", ...route, request: body.request }, login) : denied();
  }
  const offer = (login, request, signup) => dispatch(env, ctx,
    { kind: "native_offer", ...route, request, signup, serviceAccount: selection === "new" }, login);
  if (locate) {
    const signup = body?.signup === true;
    const refresh = body?.refresh;
    if (fields !== (signup || refresh ? 4 : 3) || (refresh && !validAdmission(refresh))) return invalid();
    const found = await locateNative(env.AUTH_DB, env.RECOVERY_SERVICE, body, env.DISCORD_ADMISSION && env, consent);
    if (!found) return denied();
    if (found.offer) {
      const result = await offer(found.login, refresh, signup);
      if (!signup || !result.ok) return result;
      const challenge = await challengeRecovery(env.AUTH_DB, env.RECOVERY_SERVICE, await recoveryKey(env), found.login);
      return challenge ? json(200, { ...await result.json(), challenge }) : denied();
    }
    if (found.multiple) return json(409, { error: "multiple_networks" });
    if (found.candidates) {
      const result = await dispatch(env, ctx, { kind: "native_return", ...route, candidates: found.candidates }, found.login);
      if (!result.ok) return json(409, { error: "multiple_networks" });
      const { account } = await result.json();
      if (!found.candidates.includes(account)) return denied();
      return dispatch(env, ctx, { kind: "native_directory", network: genesis, account, serviceAccount: false }, found.login);
    }
    const { network, account, login } = found;
    return dispatch(env, ctx, { kind: "native_directory", network, account, serviceAccount: !!selection }, login);
  }
  if (enroll) {
    if (!isId(body.request?.network) || fields !== 4) return invalid();
    const login = await redeemNative(env.AUTH_DB, env.RECOVERY_SERVICE, body, consent);
    if (!login) return denied();
    const result = await offer(login, undefined, true);
    if (!result.ok) return result;
    const { admission } = await result.json();
    if (Uint8Array.from(admission.network_pin.network).toHex() !== body.request.network) return denied();
    try {
      const receipt = await enrollRecovery(env.AUTH_DB, env.RECOVERY_SERVICE, await recoveryKey(env), login, body.request);
      return receipt ? json(200, receipt) : denied();
    } catch (error) {
      if (error instanceof AlreadyLinkedToDifferentDiscordError) return denied();
      throw error;
    }
  }
  const { network, account } = body?.request ?? {};
  if (!isId(network) || !isId(account) || fields !== 4) return invalid();
  if (admit && !validAdmission(body.request)) return invalid();
  const login = await redeemNative(env.AUTH_DB, env.RECOVERY_SERVICE, body, consent);
  if (!login) return denied();
  if (admit) {
    const response = await dispatch(env, ctx, { kind: "native_admit", ...route, request: body.request }, login);
    if (!response.ok) return response;
    // Publish to the guest's own directory object too, using the same
    // independent bootstrap and enrollment checks as a signed upload.
    const { proof, account: guest, membership } = await response.json();
    if (!isId(guest) || !isId(membership) || guest === founder) return denied();
    const scope = { network, account: guest };
    // Same bound as the peer: at most 12 MiB / (256 checks × 32 bytes).
    let step = proof;
    for (let batch = 0; batch <= 1536; batch++) {
      const saved = await dispatch(env, ctx, { kind: "advance", ...scope, membership, proof: step }, login);
      if (!saved.ok) return saved;
      step = await saved.json();
      if (step === true) return dispatch(env, ctx, { kind: "native_directory", ...scope }, login);
      if (typeof step?.resume !== "string" || step.resume.length !== 36 || Object.keys(step).length !== 1) return denied();
    }
    return denied();
  }
  return dispatch(env, ctx, { kind: "sign_in", network, account, request: body.request, serviceAccount: !!selection }, login);
}

export async function deviceRecovery(request, env, ctx) {
  const url = new URL(request.url);
  if (request.method !== "POST" || url.protocol !== "https:" || url.origin !== env.PUBLIC_ORIGIN
      || url.pathname !== "/recovery/device" || url.search
      || ["Origin", "Cookie", "Authorization"].some(name => request.headers.has(name))) return invalid();
  const body = await readJson(request, proofLimit).catch(() => null);
  return body ? dispatch(env, ctx, body) : invalid();
}
