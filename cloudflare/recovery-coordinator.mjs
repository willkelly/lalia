import { isId, verifySignature } from "./proof.mjs";
import { verifyApproval, verifyNotice } from "./recovery-proof.mjs";

function exact(body, keys) {
  return body && typeof body === "object" && !Array.isArray(body)
    && Object.keys(body).length === keys.length && keys.every(key => Object.hasOwn(body, key));
}

function validShape(body) {
  switch (body?.kind) {
    case "begin":
    case "finalize":
      return exact(body, ["kind", "request", "signatures"]);
    case "cancel": {
      const fields = ["kind", "request", "by", "signature"];
      if (body.by === "old_code") return exact(body, fields);
      return body.by === "signed_in_device" && exact(body, [...fields, "device"]) && isId(body.device);
    }
    default:
      return false;
  }
}

function invalidProof(error) {
  if (error instanceof TypeError) return null;
  throw error;
}

function verifiedNotice(request, record, service, phase, pendingSignature) {
  if (record?.row?.phase !== phase) return null;
  const { row, signature } = record;
  return verifyNotice(request, { row, signature }, service, pendingSignature).catch(invalidProof);
}

async function cancellation(by, device, signature, signer, pending) {
  const { network, account, authority, attempt, binding } = pending.row;
  const suffix = by === "old_code" ? [0] : [1, ...Uint8Array.fromHex(device)];
  const message = new Uint8Array([
    ...new TextEncoder().encode("lalia/recovery/cancel\0"),
    ...Uint8Array.fromHex(binding), ...Uint8Array.fromHex(pending.signature), ...suffix,
  ]);
  if (!await verifySignature(signer, signature, message)) return null;
  return { kind: "cancel", network, account, authority, attempt, binding, by, device };
}

/**
 * Apply parsed, untrusted JSON to a RecoveryStore configured to sign with
 * the pinned service key. Supply trusted now (Unix ms) for every operation
 * and fresh_discord_match from a new verified sign-in for each operation
 * (including retries) except for old-code cancellation.
 *
 * certified is the independent active roster evidence for verifyApproval.
 * Cancellation needs just the current network, account and authority, plus
 * the active cancelling device and its signer for signed_in_device. The
 * original request's tip and initiating device can be obsolete in that case.
 *
 * The store's synchronous isCurrent(event) must recheck the authority chain
 * and these facts through commit. event.request is the exact signed target;
 * event.device and event.signer identify the actor, not necessarily its initiator.
 * Reject invalid proofs with null; propagate signing and storage failures.
 */
export async function applyOperation(store, service, body, trusted) {
  if (!validShape(body) || !isId(service)) return null;
  const { kind, by, device, signature } = body;
  const { now, fresh_discord_match } = trusted ?? {};
  if (by !== "old_code" && fresh_discord_match !== true) return null;
  const certified = { ...trusted?.certified };
  if (by === "signed_in_device" && certified.device !== device) return null;
  const signer = by === "old_code" ? certified.authority : certified.signer;
  const request = Object.freeze({ ...body.request });
  const { attempt } = request;
  if (!Number.isSafeInteger(attempt) || attempt < 1
      || !["network", "account", "authority"].every(key =>
        isId(request[key]) && request[key] === certified[key])) return null;

  const signatures = kind === "cancel" ? undefined : Object.freeze({ ...body.signatures });
  const pending = kind === "begin" ? null : store.pending(request);
  if (kind !== "begin" && !await verifiedNotice(request, pending, service, "pending")) return null;

  const event = kind === "cancel"
    ? await cancellation(by, device, signature, signer, pending)
    : await verifyApproval(kind, request, signatures, certified, pending?.signature).catch(invalidProof);
  if (!event) return null;

  const result = await store.apply({ ...event, request, signatures, service, signer, now, fresh_discord_match });
  // A retry can return a stored receipt without invoking the signer.
  const phase = { begin: "pending", finalize: "finalized", cancel: "cancelled" }[kind];
  const previous = kind === "finalize" ? pending.signature : undefined;
  return await verifiedNotice(request, result, service, phase, previous) ? result : null;
}

// For an authenticated device of this account, after a notification or a
// lost response. This proves what was signed, not that the wait is still
// pending or that the device is still active. The caller supplies the
// independently certified facts at the original frontier.
export async function approvalEvidence(store, service, scope, certified) {
  const first = store.approval(scope, "pending");
  if (!first) return null;
  const last = store.approval(scope, "finalized");
  const { request, signatures: begin, notice: pending } = first;
  if (!["network", "account", "authority", "attempt"].every(k => scope[k] === request?.[k])) {
    return null;
  }
  try {
    await verifyNotice(request, pending, service);
    if (pending.row.phase !== "pending") return null;
    await verifyApproval("begin", request, begin, certified);
    if (!last) return { request, begin, pending };
    const { signatures: finalize, notice: finalized } = last;
    if (finalized.row.phase !== "finalized") return null;
    await verifyNotice(request, finalized, service, pending.signature);
    const event = await verifyApproval("finalize", last.request, finalize, certified, pending.signature);
    if (event.binding !== finalized.row.binding) return null;
    return { request, begin, pending, finalize, finalized };
  } catch (error) {
    return invalidProof(error);
  }
}
