import { isId } from "./proof.mjs";

const day = 24 * 60 * 60 * 1000;

function delay(authorizer) {
  if (authorizer === "original_root") return 7 * day;
  if (authorizer === "active_paired") return 14 * day;
  return null;
}

function time(value) {
  return Number.isSafeInteger(value) && value >= 0 && !Object.is(value, -0);
}

function transition(row) {
  return { row, notice: { ...row } };
}

function retry(row) {
  return { row, notice: null };
}

/**
 * Lost-code coordination (doc/recovery.md). Use one durable row per network
 * account and current authority, initially null. IDs and digests are 32-byte
 * lowercase hex. Supply only verified public facts, never a request body:
 *
 * - Every event has kind, trusted service time now (Unix ms), network,
 *   account and authority. Check the current authority against the verified
 *   chain, including offline recoveries, before accepting a replacement.
 * - begin/finalize: fresh_discord_match === true means a new sign-in with
 *   the Discord identity linked at signup for THIS operation. Reverify the
 *   operation-specific device signature, active status and authorizer
 *   (original_root or active_paired) each time. binding commits to the
 *   genesis, account revision, prior authority, attempt (1, then increment after
 *   cancellation), device, verified roster tip and exact replacement,
 *   including both public keys and a digest of every rewrapped generation.
 *   Recompute it from
 *   current proofs; don't copy facts from the pending row. The finalization
 *   signature must also cover the signed pending notice.
 * - cancel: verify a signed_in_device or old_code proof (by) targeting
 *   this attempt and binding. A device must also present a fresh Discord
 *   match for cancellation; old_code alone suffices without Discord.
 * - recover: old_code === true certifies a verified offline rotation to
 *   successor. It supersedes any pending request without knowing its digest.
 *
 * null rejects the event for this policy; offline recovery itself never
 * depends on the service. On success persist row; notice is null on an
 * exact retry. Only a new finalized notice authorizes the bound replacement.
 * Serialize against cancellation and offline recovery through commit: sign
 * the complete notice with a distinct domain per phase, atomically commit
 * row, signed result, any authority change and notification outbox for other
 * signed-in devices. Publish only after commit. On a lost reply return the
 * stored result keyed by scope, attempt and phase; never sign or apply twice.
 * Retain terminal rows; a new authority starts with its own empty row.
 */
export function step(row, event) {
  const { kind, now, network, account, authority, attempt, binding } = event ?? {};
  if (!time(now) || !isId(network) || !isId(account) || !isId(authority)) return null;
  if (row !== null && (row?.network !== network || row.account !== account
      || row.authority !== authority || !time(row.changed) || now < row.changed)) return null;

  if (kind === "recover") {
    const { successor } = event;
    if (event.old_code !== true || !isId(successor) || successor === authority) return null;
    if (row?.phase === "superseded" && row.successor === successor) return retry(row);
    if (row?.phase !== "pending") return null;
    return transition({ ...row, phase: "superseded", successor, changed: now });
  }

  if (!Number.isSafeInteger(attempt) || attempt < 1 || !isId(binding)) return null;
  const same = row?.attempt === attempt && row.binding === binding;
  if (kind === "cancel") {
    const { by } = event;
    if (!same || (by !== "signed_in_device" && by !== "old_code")) return null;
    if (by === "signed_in_device" && event.fresh_discord_match !== true) return null;
    if (row.phase === "cancelled" && row.by === by) return retry(row);
    if (row.phase !== "pending") return null;
    return transition({ ...row, phase: "cancelled", by, changed: now });
  }

  if (kind !== "begin" && kind !== "finalize") return null;
  const { device, authorizer, replacement } = event;
  const wait = delay(authorizer);
  if (event.fresh_discord_match !== true || !isId(device) || wait === null
      || !isId(replacement) || replacement === authority) return null;

  if (kind === "begin" && !same) {
    // The signed attempt number fences old retries without a list of digests.
    if (row !== null && (row.phase !== "cancelled" || row.binding === binding)) return null;
    if (attempt !== (row?.attempt ?? 0) + 1 || !time(now + wait)) return null;
    return transition({
      network, account, authority, attempt, binding, device, authorizer, replacement,
      phase: "pending", started: now, eligible: now + wait, changed: now,
    });
  }

  if (!same || row.device !== device || row.authorizer !== authorizer
      || row.replacement !== replacement || !time(row.started)
      || !time(row.eligible) || row.eligible !== row.started + wait) return null;
  if (kind === "begin" || row.phase === "finalized") return retry(row);
  if (row.phase !== "pending" || now < row.eligible) return null;
  return transition({ ...row, phase: "finalized", changed: now });
}
