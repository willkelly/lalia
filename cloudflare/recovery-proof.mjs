import { isId, isSignature, verifySignature } from "./proof.mjs";

const certifiedFields = ["network", "account", "authority", "device", "tip", "signer", "root"];
const fields = [...certifiedFields, "replacement", "recipient", "wraps"];
const rowIds = ["network", "account", "authority", "device", "replacement", "binding"];
const rowFields = [...rowIds, "authorizer", "attempt", "phase", "started", "eligible", "changed"];
const day = 86400000;

function check(valid) {
  if (!valid) throw new TypeError("Invalid recovery proof");
}

function exact(value, keys) {
  check(value && typeof value === "object" && !Array.isArray(value)
    && Object.keys(value).length === keys.length && keys.every(key => Object.hasOwn(value, key)));
}

function u64(value) {
  check(Number.isSafeInteger(value) && value >= 0 && !Object.is(value, -0));
  const bytes = new Uint8Array(8);
  new DataView(bytes.buffer).setBigUint64(0, BigInt(value));
  return bytes;
}

function transcript(label, ...parts) {
  const prefix = new TextEncoder().encode(`lalia/recovery/${label}\0`);
  const message = new Uint8Array(parts.reduce((n, part) => n + part.length, prefix.length));
  message.set(prefix);
  let offset = prefix.length;
  for (const part of parts) {
    message.set(part, offset);
    offset += part.length;
  }
  return message;
}

const readWindow = 5 * 60 * 1000;

function readChallenge(service, nonce, issued, upload) {
  check(isId(service) && isId(nonce));
  return transcript(upload ? "advance-challenge" : "status-challenge", Uint8Array.fromHex(service + nonce), u64(issued));
}

// Issuance is stateless and discloses nothing about any account.
export async function statusChallenge(service, privateKey, issued, upload = false) {
  const nonce = crypto.getRandomValues(new Uint8Array(32)).toHex();
  const bytes = readChallenge(service, nonce, issued, upload);
  const signature = new Uint8Array(await crypto.subtle.sign("Ed25519", privateKey, bytes)).toHex();
  if (!await verifySignature(service, signature, bytes)) throw new Error("Wrong recovery service key");
  return { service, nonce, issued, signature };
}

// Check an upload ticket before a cold directory verification. The ticket
// alone is public: only a verified signer can commit a first view.
async function checkChallenge(service, challenge, now, upload) {
  exact(challenge, ["service", "nonce", "issued", "signature"]);
  const { nonce, issued } = challenge;
  check(service === challenge.service && Number.isSafeInteger(now)
    && issued <= now && now - issued < readWindow && issued + readWindow <= Number.MAX_SAFE_INTEGER);
  check(await verifySignature(service, challenge.signature, readChallenge(service, nonce, issued, upload)));
  return { nonce, expires: issued + readWindow };
}

export async function verifyReadChallenge(service, body, now, upload) {
  const { network, account, authority, device, challenge, signature } = body;
  exact(body, ["network", "account", "authority", "device", "challenge", "signature",
    ...upload ? ["membership", "tip"] : []]);
  check([network, account, authority].every(isId) && (device === null || isId(device)) && isSignature(signature));
  if (upload) check(isId(body.membership) && isId(body.tip));
  return checkChallenge(service, challenge, now, upload);
}

export async function verifyDirectoryRead(service, body, signer, now) {
  exact(body, ["network", "account", "endpoint", "tip", "challenge", "signature"]);
  const { network, account, endpoint, tip, challenge, signature } = body;
  check([network, account, endpoint, tip, signer].every(isId) && isSignature(signature));
  const ticket = await checkChallenge(service, challenge, now, false);
  const message = transcript("directory-read",
    Uint8Array.fromHex(challenge.signature + network + account + endpoint + tip));
  check(await verifySignature(signer, signature, message));
  return ticket;
}

export async function verifyOwnerReport(service, body, signer, now) {
  exact(body, ["network", "account", "device", "tip", "challenge", "heads", "signature"]);
  const { network, account, device, tip, challenge, heads, signature } = body;
  check([network, account, device, tip, signer].every(isId) && isSignature(signature));
  check(Array.isArray(heads) && heads.length > 0 && heads.length <= 256
    && heads.every(h => Number.isSafeInteger(h?.sequence)
      && Array.isArray(h.event) && h.event.length === 32 && h.event.every(b => Number.isInteger(b) && b >= 0 && b <= 255)));
  const ticket = await checkChallenge(service, challenge, now, true);
  const message = transcript("owner-heads",
    Uint8Array.fromHex(challenge.signature + network + account + device + tip),
    ...heads.map(h => Uint8Array.from(h.event)));
  check(await verifySignature(signer, signature, message));
  return ticket;
}

// The caller must atomically consume the nonce and recheck the verified
// directory before releasing the status. Never use this to authorize writes.
export async function verifyStatusRead(service, body, certified, now, upload = false) {
  const { network, account, authority, device, challenge, signature } = body;
  const ticket = await verifyReadChallenge(service, body, now, upload);
  check(certified?.network === network && certified.account === account && certified.authority === authority);
  const code = device === null;
  check(code ? certified.device === undefined : certified.device === device);
  const message = transcript(upload ? "advance-proof" : "status-read",
    Uint8Array.fromHex(challenge.signature + network + account + authority),
    code ? Uint8Array.of(0) : Uint8Array.fromHex("01" + device),
    upload ? Uint8Array.fromHex(body.membership + body.tip) : []);
  check(await verifySignature(code ? authority : certified.signer, signature, message));
  return ticket;
}

function pendingBytes(signature) {
  check(isSignature(signature));
  return Uint8Array.fromHex(signature);
}

function authorizer(root) {
  return root === "00".repeat(32) ? "active_paired" : "original_root";
}

export async function binding(request) {
  exact(request, [...fields, "attempt"]);
  check(fields.every(key => isId(request[key])) && request.replacement !== request.authority
    && request.attempt > 0);
  const message = transcript("request", ...fields.map(key => Uint8Array.fromHex(request[key])),
    u64(request.attempt));
  return new Uint8Array(await crypto.subtle.digest("SHA-256", message)).toHex();
}

function facts(request, digest) {
  const { network, account, authority, attempt, device, root, replacement } = request;
  return { network, account, authority, attempt, device, replacement,
    authorizer: authorizer(root), binding: digest };
}

/**
 * Supply independently certified current network, account, authority, active
 * device, tip, signer and root (zero for a paired device). If supplied,
 * authorizer must agree with root. On finalize supply the verified pending
 * signature from storage. Add trusted now and a fresh
 * Discord match to the returned event before calling recovery-policy.step.
 */
export async function verifyApproval(kind, request, signatures, certified, pendingSignature) {
  check(kind === "begin" || kind === "finalize");
  check(kind === "finalize" || pendingSignature === undefined);
  request = { ...request };
  const role = authorizer(request.root);
  if (certified && Object.hasOwn(certified, "authorizer")) check(certified.authorizer === role);
  check(certifiedFields.every(key => certified?.[key] === request[key]));
  const root = role === "original_root";
  exact(signatures, root ? ["device", "replacement", "root"] : ["device", "replacement"]);
  const { device, replacement, root: rootSignature } = signatures;
  const digest = await binding(request);
  const message = transcript(kind, Uint8Array.fromHex(digest),
    kind === "finalize" ? pendingBytes(pendingSignature) : []);
  check(await verifySignature(request.signer, device, message));
  if (root) check(await verifySignature(request.root, rootSignature, message));
  check(await verifySignature(request.replacement, replacement, message));
  return { kind, ...facts(request, digest) };
}

function noticeMessage(row, pendingSignature) {
  const { phase, authorizer, started, eligible, changed, by, successor } = row;
  const extra = phase === "cancelled" ? ["by"] : phase === "superseded" ? ["successor"] : [];
  exact(row, [...rowFields, ...extra]);
  check(rowIds.every(key => isId(row[key])) && row.authority !== row.replacement
    && Number.isSafeInteger(row.attempt) && row.attempt > 0);
  check(authorizer === "original_root" || authorizer === "active_paired");
  check(eligible === started + (authorizer === "original_root" ? 7 : 14) * day && changed >= started);
  check(phase === "finalized" || pendingSignature === undefined);
  let suffix = [];
  switch (phase) {
    case "pending":
      check(changed === started);
      break;
    case "finalized":
      check(changed >= eligible);
      suffix = pendingBytes(pendingSignature);
      break;
    case "cancelled":
      check(by === "old_code" || by === "signed_in_device");
      suffix = [by === "old_code" ? 0 : 1];
      break;
    case "superseded":
      check(isId(successor) && successor !== row.authority);
      suffix = Uint8Array.fromHex(successor);
      break;
    default:
      throw new TypeError("Invalid recovery phase");
  }
  return transcript(phase, Uint8Array.fromHex(row.binding), u64(started), u64(eligible),
    u64(changed), suffix);
}

// Only sign a policy transition, with its verified binding and (for a
// finalization) the corresponding committed pending signature.
export async function signNotice(row, privateKey, pendingSignature) {
  const message = noticeMessage(row, pendingSignature);
  return new Uint8Array(await crypto.subtle.sign("Ed25519", privateKey, message)).toHex();
}

// Recompute every redundant row field before trusting the signed digest.
export async function verifyNotice(request, notice, service, pendingSignature) {
  exact(notice, ["row", "signature"]);
  const { signature } = notice;
  const row = { ...notice.row };
  const message = noticeMessage(row, pendingSignature);
  request = { ...request };
  const expected = facts(request, await binding(request));
  check(Object.keys(expected).every(key => row[key] === expected[key]));
  if (row.phase === "finalized") {
    const pending = { ...row, phase: "pending", changed: row.started };
    check(await verifySignature(service, pendingSignature, noticeMessage(pending)));
  }
  check(await verifySignature(service, signature, message));
  return row;
}
